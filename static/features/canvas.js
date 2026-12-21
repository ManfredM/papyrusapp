  function setDocEnabled(enabled) {
    updateCommentControl();
    updateEditingControl();
    if (typeof updateReaderViewControl === 'function') updateReaderViewControl();
    // While the shown document's turn runs the header lock owns every disabled
    // state — a mid-turn refresh may repaint hidden/shown but must not
    // re-enable anything (DET-PAP-092 4); another document's turn does not (#1420).
    const effective = enabled && !selectedTurnActive() && !(typeof designApplying !== 'undefined' && designApplying);
    const authored = !!current && !current.immutable && !current.waiting_drop && !activeReceivedReview;
    const deliverable = !!current && !activeReceivedReview;
    const deliveryEnabled = deliverable && !selectedTurnActive() && !current.waiting_drop && (effective || current.immutable);
    // REQ-PAP-314 / UT-PAP-574: refresh admission after in-turn hydration.
    updateHeader({
      designs: { enabled: designWorkspaceNavigationReady() },
      designSelect: { visible: true, enabled: effective && !current?.waiting_drop },
      share: { visible: !!current, disabled: !current, onClick: hook('share') },
      actions: {
        ...headerModel.actions,
        email: { ...headerModel.actions.email, visible: deliverable, disabled: !deliveryEnabled, onClick: hook('email') },
        download: { ...headerModel.actions.download, visible: deliverable, disabled: !deliveryEnabled, onClick: hook('download') },
        print: { ...headerModel.actions.print, visible: authored, disabled: !effective, onClick: hook('print') },
        clone: { ...headerModel.actions.clone, visible: !!current, onClick: hook('clone') },
        ...(typeof clearValuesAction === 'function' ? { clearValues: clearValuesAction(authored, effective) } : {}),
      },
    });
    renderDocumentHistory(currentHistory);
  }

  // REQ-PAP-075 / issue #948: which document and which render the frame
  // holds, so an observer can tell the final frame from an outgoing one.
  let canvasRenderGeneration = 0;
  function stampCanvas() {
    canvasEl.dataset.documentId = current?.id || '';
    canvasEl.dataset.renderGeneration = String(++canvasRenderGeneration);
  }
  function designWorkspaceNavigationReady() {
    return !streaming
      && !(typeof designApplying !== 'undefined' && designApplying)
      && (typeof workspaceStartupReady === 'undefined' || workspaceStartupReady)
      && !(typeof documentPresentationPending !== 'undefined' && documentPresentationPending)
      && !(typeof designWorkspaceEntering === 'function' && designWorkspaceEntering());
  }

  const historyUsesMeta = /Mac|iPhone|iPad|iPod/.test(navigator.platform || '');
  let currentHistory = { undo: null, redo: null };
  function renderDocumentHistory(view = { undo: null, redo: null }) {
    currentHistory = view;
    const authored = !!current && !current.immutable && !current.waiting_drop && !activeReceivedReview;
    const projected = PapyrusHistoryControls.presentation(view, t);
    updateHeader({
      history: {
        visible: authored,
        undo: { enabled: authored && !selectedTurnActive() && !projected.undo.disabled, label: projected.undo.label, onClick: hook('undo') },
        redo: { enabled: authored && !selectedTurnActive() && !projected.redo.disabled, label: projected.redo.label, onClick: hook('redo') },
      },
    });
    postHistoryStateToCanvas();
  }
  function postHistoryStateToCanvas() {
    const target = canvasEl.contentWindow;
    if (target) target.postMessage({
      type: 'papyrus-history-state',
      undo: !!currentHistory.undo,
      redo: !!currentHistory.redo,
    }, '*');
  }

  async function refreshDocumentHistory({ preserveCanvas = false } = {}) {
    if (!current || current.immutable || current.waiting_drop) { renderDocumentHistory(); return; }
    const documentId = current.id;
    const envelope = await api('/documents/' + documentId + '/history');
    if (!current || current.id !== documentId) return;
    if (envelope.document.body_html !== currentBody || envelope.document.design !== current.design) {
      current = envelope.document;
      currentBody = envelope.document.body_html;
      updateHeader({ designSelect: { value: current.design } });
      if (!preserveCanvas) {
        await loadDesignCss(current.design);
        renderCanvas(false);
        refreshSelfStyled();
      }
    }
    renderDocumentHistory({ undo: envelope.undo, redo: envelope.redo });
  }

  async function applyDocumentHistory(direction) {
    if (!current || current.immutable || !currentHistory[direction] || selectedTurnActive()) return;
    if (!await settleInlineEdits()) return;
    const documentId = current.id;
    try {
      const envelope = await api('/documents/' + documentId + '/history/' + direction, {
        method: 'POST', ifMatch: true,
      });
      if (!current || current.id !== documentId) return;
      current = envelope.document;
      currentBody = current.body_html;
      updateHeader({ designSelect: { value: current.design } });
      await loadDesignCss(current.design);
      renderCanvas(false);
      refreshSelfStyled();
      renderDocumentHistory({ undo: envelope.undo, redo: envelope.redo });
      await refreshDocumentVersion();
      await refreshList();
      status(t('history.applied', {
        action: direction === 'undo' ? t('history.didUndo') : t('history.didRedo'),
      }));
    } catch (error) {
      await restoreCanvasOnly(documentId).catch(() => {});
      await refreshDocumentHistory().catch(() => {});
      status(error.message, true);
    }
  }

  headerHooks.undo = () => { void applyDocumentHistory('undo'); };
  headerHooks.redo = () => { void applyDocumentHistory('redo'); };

  // REQ-PAP-177 / DET-PAP-009 (issue #378): the explicit act that empties a
  // document's entered values, shown only while it holds any.
  function enteredValueCount(bodyHtml) {
    const text = documentStateText(bodyHtml);
    if (!text) return 0;
    try {
      const value = JSON.parse(text);
      return value && typeof value === 'object' && !Array.isArray(value) ? Object.keys(value).length : 0;
    } catch (_) { return 0; }
  }
  function clearValuesAction(authored = !!current && !current.immutable && !activeReceivedReview, effective = !selectedTurnActive()) {
    // REQ-PAP-382 / DET-PAP-380 (issue #1484): on a received document the
    // same place offers the reader's own reset, shown while they entered any.
    if (current && current.immutable && !activeReceivedReview) {
      const view = readerEntryViews.get(current.id);
      return { ...headerModel.actions.clearValues, label: t('header.clearMyEntries'),
        visible: !!(view && view.entries), disabled: false, onClick: hook('clearValues') };
    }
    return { ...headerModel.actions.clearValues, label: null, visible: authored && enteredValueCount(currentBody) > 0,
      disabled: !effective, onClick: hook('clearValues') };
  }
  function refreshClearValuesAction() {
    updateHeader({ actions: { ...headerModel.actions, clearValues: clearValuesAction() } });
  }
  async function clearEnteredValues() {
    if (current && current.immutable && !activeReceivedReview) return clearReaderEntries();
    if (!current || selectedTurnActive()) return;
    const documentId = current.id;
    await flushStateWrite(documentId);
    const count = enteredValueCount(currentBody);
    if (!count || !current || current.id !== documentId) return;
    const confirmed = await appConfirm(t('clearValues.message', { count }), t('clearValues.confirm', { count }),
      t('clearValues.keep'), 'danger-primary', false, t('clearValues.title'));
    if (!confirmed || !current || current.id !== documentId) return;
    try {
      await api('/documents/' + documentId + '/state', { method: 'DELETE', ifMatch: true });
      await refreshDocumentHistory();
      refreshClearValuesAction();
      await refreshList().catch(() => {});
    } catch (err) {
      status(err && err.message ? err.message : t('clearValues.failed'));
    }
  }
  headerHooks.clearValues = clearEnteredValues;

  // REQ-PAP-382 / DET-PAP-380 (issue #1484): what the reader entered into a
  // received document lives beside it (DD-184); the views are held with the
  // document-state section below.
  async function loadReaderEntries(documentId) {
    try {
      const view = await api('/documents/' + documentId + '/reader-entries');
      const state = view && view.state && typeof view.state === 'object' && !Array.isArray(view.state) ? view.state : null;
      // Issue #1515: the recipient's own text, by open text block anchor.
      const text = view && view.text && typeof view.text === 'object' && !Array.isArray(view.text) ? view.text : {};
      readerEntryViews.set(documentId, { state, text, entries: !!(view && view.entries) });
    } catch (err) {
      // Shown with its signed state; a write then reports the failure itself.
      console.warn('[papyrus] reader entries could not be read', err);
      readerEntryViews.set(documentId, { state: null, text: {}, entries: false });
    }
    return readerEntryViews.get(documentId);
  }
  function refreshReceivedVersionBadge() {
    if (!current || !current.immutable || activeReceivedReview) return;
    const version = current.pedigree && current.pedigree.root.version;
    const view = readerEntryViews.get(current.id);
    showDocumentVersionState({ kind: 'received', version, entries: Boolean(view && view.entries), actionable: false });
  }
  async function clearReaderEntries() {
    const documentId = current.id;
    await flushStateWrite(documentId).catch(() => {});
    const view = readerEntryViews.get(documentId);
    if (!view || !view.entries || !current || current.id !== documentId) return;
    const confirmed = await appConfirm(t('readerEntries.clearMessage'), t('readerEntries.clearConfirm'),
      t('readerEntries.clearKeep'), 'danger-primary', false, t('readerEntries.clearTitle'));
    if (!confirmed || !current || current.id !== documentId) return;
    try {
      const cleared = await api('/documents/' + documentId + '/reader-entries', { method: 'DELETE' });
      readerEntryViews.set(documentId, { state: cleared && cleared.state, text: {}, entries: false });
      refreshClearValuesAction();
      refreshReceivedVersionBadge();
      if (current && current.id === documentId && current.immutable) renderReceivedCanvas(current.source_html);
    } catch (err) {
      status(err && err.message ? err.message : t('readerEntries.clearFailed'));
    }
  }

  // Header streaming lock (REQ-PAP-120 / DET-PAP-092): on turn start every
  // native header control is disabled behind a snapshot of its prior state;
  // turn end restores that exact state. Enhanced-select triggers follow their
  // select through refresh(), so only native controls are captured.
  // DET-PAP-092 under DET-PAP-268: the streaming lock is a model state. A
  // locked render disables header actions/settings but preserves conversation
  // navigation so a narrow drawer can reopen to Stop (REQ-PAP-120); unlock is an
  // ordinary render of the unlocked model — the exact prior state, because the
  // model never stopped being the single source. Re-rendering also closes any
  // open picker menu, which the snapshot lock had to do by hand.
  function lockHeader() {
    postInlineEnabled(false);
    updateHeader({ locked: true });
    updateChat({ locked: selectedTurnActive() });
  }
  function unlockHeader() {
    postInlineEnabled(!selectedTurnActive());
    updateHeader({ locked: false });
    updateChat({ locked: selectedTurnActive() });
  }

  /**
   * Issue #1424 (REQ-PAP-077, DD-172): a copy keeps its references and stored
   * files. Folders and files on disk come along only when the author allows
   * them for the copy, asked once for all of them; either answer makes the
   * copy. A list that changed while the question was open is asked again,
   * never answered with a stale yes.
   */
  async function cloneWithSources(sourceId, placement) {
    for (;;) {
      const sources = await api('/documents/' + encodeURIComponent(sourceId) + '/sources');
      const onDisk = ((sources && sources.sources) || [])
        .filter(source => !source.kind || source.kind === 'folder' || source.kind === 'disk_file');
      let disk = 'omit';
      if (onDisk.length) {
        const allowed = await appConfirm(
          t('docactions.cloneSourcesDetail', { names: onDisk.map(source => source.name).join('\n') }),
          t('docactions.cloneSourcesAllow'),
          t('docactions.cloneSourcesWithout'),
          'primary',
          false,
          t('docactions.cloneSourcesTitle')
        );
        if (allowed) disk = 'allow';
      }
      try {
        return await api('/documents/' + sourceId + '/clone' + placement, {
          method: 'POST',
          body: JSON.stringify({ disk_sources: disk, sources_generation: sources.generation }),
        });
      } catch (error) {
        if (!error || error.code !== 'sources_changed') throw error;
      }
    }
  }

  headerHooks.clone = async () => {
    if (!current) return;
    const source = current;
    status(t('docactions.cloning', { title: source.title }));
    try {
      const placement = currentFolderId
        ? '?folder_id=' + encodeURIComponent(currentFolderId) : '';
      const clone = await cloneWithSources(source.id, placement);
      await refreshList();
      await openDoc(clone.id);
      status(t('docactions.cloneCreated', { title: clone.title }));
    } catch (error) { status(error.message, true); }
  };

  // REQ-PAP-473 / REQ-PAP-045: Send by email opens the canonical email choice
  // dialog (Copy formatted email, Open formatted draft .eml, Attach signed document).
  let emailDialogState = { busy: false, feedback: null, state: 'Ready', documentId: null, documentTitle: '' };

  function emailDialogCopy() {
    return {
      eyebrow: t('emailDialog.eyebrow'),
      title: t('emailDialog.title'),
      webmailBadge: t('emailDialog.webmailBadge'),
      copyTitle: t('emailDialog.copyTitle'),
      copyDetail: t('emailDialog.copyDetail'),
      copyAction: t('emailDialog.copyAction'),
      draftTitle: t('emailDialog.draftTitle'),
      draftDetail: t('emailDialog.draftDetail'),
      draftAction: t('emailDialog.draftAction'),
      signedTitle: t('emailDialog.signedTitle'),
      signedDetail: t('emailDialog.signedDetail'),
      signedAction: t('emailDialog.signedAction'),
    };
  }

  function emailWarningSuffix(warnings) {
    if (!Array.isArray(warnings) || !warnings.length) return '';
    const notes = [];
    if (warnings.includes('scripts_omitted')) notes.push(t('emailDialog.warnScripts'));
    if (warnings.includes('svg_simplified')) notes.push(t('emailDialog.warnSvg'));
    if (warnings.includes('inline_images_clipboard')) notes.push(t('emailDialog.warnClipboardImages'));
    return notes.length ? ' ' + notes.join(' ') : '';
  }

  function renderEmailDialog({ open = false } = {}) {
    const previous = el('email-dialog');
    const dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'email-dialog',
      state: emailDialogState.state,
      mode: 'application',
      model: {
        closeLabel: t('action.close'),
        documentTitle: emailDialogState.documentTitle,
        busy: emailDialogState.busy,
        feedback: emailDialogState.feedback,
        copy: emailDialogCopy(),
      },
      actions: {
        'copy-formatted': copyFormattedEmail,
        'open-draft': openFormattedEmailDraft,
        'attach-signed': attachSignedEmailDocument,
      },
    });
    if (open && dialog && !dialog.open) dialog.showModal();
    return dialog;
  }

  async function writeFormattedEmailToClipboard(html, text) {
    if (navigator.clipboard && typeof navigator.clipboard.write === 'function' && typeof ClipboardItem === 'function') {
      const item = new ClipboardItem({
        'text/html': new Blob([html], { type: 'text/html' }),
        'text/plain': new Blob([text], { type: 'text/plain' }),
      });
      await navigator.clipboard.write([item]);
      return;
    }
    const listener = (event) => {
      event.clipboardData.setData('text/html', html);
      event.clipboardData.setData('text/plain', text);
      event.preventDefault();
    };
    document.addEventListener('copy', listener);
    try {
      const ok = document.execCommand('copy');
      if (!ok) throw new Error(t('emailDialog.copyFailed'));
    } finally {
      document.removeEventListener('copy', listener);
    }
  }

  async function copyFormattedEmail() {
    if (!current || emailDialogState.busy) return;
    const documentId = current.id;
    emailDialogState = { ...emailDialogState, busy: true, feedback: { text: t('emailDialog.copyPreparing'), variant: 'info' }, state: 'Ready' };
    renderEmailDialog({ open: true });
    try {
      await settleStateWrites(documentId);
      if (!current || current.id !== documentId) return;
      const res = await api('/documents/' + documentId + '/email-format', {
        method: 'POST', body: JSON.stringify({}),
      });
      await writeFormattedEmailToClipboard(res.html || '', res.text || '');
      const message = t('emailDialog.copiedSuccess') + emailWarningSuffix(res.warnings);
      emailDialogState = { ...emailDialogState, busy: false, feedback: { text: message, variant: 'success' }, state: 'Copied' };
      renderEmailDialog({ open: true });
      status(message);
    } catch (e) {
      const msg = (e && e.message) || t('emailDialog.copyFailed');
      emailDialogState = { ...emailDialogState, busy: false, feedback: { text: msg, variant: 'error' }, state: 'Error' };
      renderEmailDialog({ open: true });
      status(msg, true);
    }
  }

  async function openFormattedEmailDraft() {
    if (!current || emailDialogState.busy) return;
    const documentId = current.id;
    emailDialogState = { ...emailDialogState, busy: true, feedback: { text: t('emailDialog.draftPreparing'), variant: 'info' }, state: 'Ready' };
    renderEmailDialog({ open: true });
    try {
      await settleStateWrites(documentId);
      if (!current || current.id !== documentId) return;
      const res = await api('/documents/' + documentId + '/email-draft', {
        method: 'POST', body: JSON.stringify({}),
      });
      if (res && res.published) { await refreshDocumentVersion(); await refreshExportState(); }
      const pubPrefix = res && res.published ? t('docactions.publishedVersion', { version: publicationVersion(res) }) + ' ' : '';
      if (res && res.ok && res.opened) {
        const message = pubPrefix + t('emailDialog.draftOpened') + emailWarningSuffix(res.warnings);
        emailDialogState = { ...emailDialogState, busy: false, feedback: { text: message, variant: 'success' }, state: 'Ready' };
        renderEmailDialog({ open: true });
        status(message);
      } else if (res && res.ok === false && res.message) {
        emailDialogState = { ...emailDialogState, busy: false, feedback: { text: pubPrefix + res.message, variant: 'error' }, state: 'Error' };
        renderEmailDialog({ open: true });
        status(pubPrefix + res.message, true);
      } else {
        const message = pubPrefix + t('emailDialog.draftPrepared', { title: current.title }) + emailWarningSuffix(res?.warnings);
        emailDialogState = { ...emailDialogState, busy: false, feedback: { text: message, variant: 'success' }, state: 'Ready' };
        renderEmailDialog({ open: true });
        status(message);
      }
    } catch (e) {
      const msg = (e && e.message) || t('emailDialog.draftFailed');
      emailDialogState = { ...emailDialogState, busy: false, feedback: { text: msg, variant: 'error' }, state: 'Error' };
      renderEmailDialog({ open: true });
      status(msg, true);
    }
  }

  async function attachSignedEmailDocument() {
    if (!current) return;
    const dialog = el('email-dialog');
    if (dialog && dialog.open) dialog.close();
    const documentId = current.id;
    status(t('docactions.emailPreparing', { title: current.title }));
    try {
      await settleStateWrites(documentId);
      if (!current || current.id !== documentId) return;
      const res = await api('/documents/' + documentId + '/email', {
        method: 'POST', body: JSON.stringify({}),
      });
      if (res && res.published) { await refreshDocumentVersion(); await refreshExportState(); }
      const emailExport = exportOutcomeText(res);
      const emailExportSuffix = emailExport ? ' ' + emailExport.text : '';
      if (res && res.ok && res.opened) status((res.published ? t('docactions.publishedVersion', { version: publicationVersion(res) }) + ' ' : '') + t('docactions.emailOpening') + emailExportSuffix, emailExport && emailExport.isError);
      else if (res && res.ok === false && res.message) status(res.message, true);
      else status(t('docactions.emailPrepared', { title: current.title }));
    } catch (e) {
      status(e.message, true);
    }
  }

  renderEmailDialog();

  headerHooks.email = async () => {
    if (!current) return;
    const documentId = current.id;
    try {
      await settleStateWrites(documentId);
      if (!current || current.id !== documentId) return;
    } catch (e) {
      status(e.message, true);
      return;
    }
    emailDialogState = {
      busy: false,
      feedback: null,
      state: 'Ready',
      documentId: current.id,
      documentTitle: current.title,
    };
    renderEmailDialog({ open: true });
  };

  // REQ-PAP-094 / DET-PAP-064: destination selection precedes publication, so
  // cancelling the native chooser has no signing or filesystem side effect.
  // Returns the completed save, so a caller that wants to keep the chosen
  // folder up to date can arm from the offer the server issued for it.
  async function saveSignedCopy() {
    if (!current) return null;
    const documentId = current.id;
    status(t('docactions.downloadChoose', { title: current.title }));
    try {
      await settleStateWrites(documentId);
      if (!current || current.id !== documentId) {
        status(t('docactions.downloadDocChanged'), true);
        return null;
      }
      const selection = await api('/documents/' + documentId + '/downloads/choose', { method: 'POST' });
      if (selection.cancelled) {
        status(t('docactions.downloadCancelled'));
        return null;
      }
      if (!current || current.id !== documentId) {
        status(t('docactions.downloadDocChanged'), true);
        return null;
      }
      status(t('docactions.signingSaving', { title: current.title }));
      const result = await api(
        '/documents/' + documentId + '/downloads/' + encodeURIComponent(selection.request_id),
        { method: 'POST' }
      );
      await refreshDocumentVersion();
      await refreshExportState();
      const saved = t(result.published ? 'docactions.downloadedPublished' : 'docactions.downloadedExisting',
        { version: publicationVersion(result), name: result.name, path: selection.path });
      const maintained = exportOutcomeText(result);
      status(maintained ? saved + ' ' + maintained.text : saved, maintained && maintained.isError);
      return result;
    } catch (error) {
      status(error.message, true);
      return null;
    }
  }
  // REQ-PAP-468 (issue #2359): download a verified historical version without
  // settling or publishing the active working draft.
  async function downloadExactPublication(publicationTarget) {
    if (!current || !publicationTarget || !Number.isInteger(publicationTarget.publication_index) || !Number.isInteger(publicationTarget.version)) {
      return null;
    }
    const documentId = current.id;
    const body = JSON.stringify({
      publication_index: publicationTarget.publication_index,
      version: publicationTarget.version,
    });
    status(t('docactions.downloadChoose', { title: current.title }));
    try {
      const selection = await api('/documents/' + documentId + '/downloads/choose', { method: 'POST', body });
      if (selection.cancelled) {
        status(t('docactions.downloadCancelled'));
        return null;
      }
      if (!current || current.id !== documentId) {
        status(t('docactions.downloadDocChanged'), true);
        return null;
      }
      status(t('docactions.signingSaving', { title: current.title }));
      const result = await api(
        '/documents/' + documentId + '/downloads/' + encodeURIComponent(selection.request_id),
        { method: 'POST', body },
      );
      status(t('docactions.downloadedExisting', {
        version: publicationVersion(result),
        name: result.name,
        path: selection.path,
      }));
      return result;
    } catch (error) {
      status(error.message, true);
      return null;
    }
  }
  headerHooks.download = async () => {
    if (currentExport) {
      if (headerHooks.exportAction) headerHooks.exportAction();
      return;
    }
    const result = await saveSignedCopy();
    // REQ-PAP-126: asked once per document and folder, right after the save.
    if (result && result.offer) openExportOffer(result.offer);
  };

  // REQ-PAP-048 / DD-027: print ONLY the document. The chrome (header, list,
  // dialog, footer) lives in THIS page, so it can never appear in the printout —
  // we print a separate, transient frame that carries just the document. That
  // frame is assembled exactly as renderCanvas assembles the live canvas (design
  // CSS + the authoritative currentBody) but WITHOUT the comment helper and
  // WITHOUT any banner (banners are sharing-only, DD-026). The sandbox keeps the
  // document's own scripts in an opaque origin — no access to the editor page,
  // its session token or storage, just like the live canvas (DD-019) — while
  // allow-modals lets this throwaway frame print itself (a cross-origin parent
  // may not call the frame's print(); the frame does it from its own script).
  // Single in-flight print at a time: a second trigger (double-click, or a
  // second ⌘P) while a print frame is alive is ignored — stacking a second
  // programmatic print is what surfaced the browser's "trying to print" prompt.
  let printFrame = null;
  async function printDoc() {
    // One gate for the button, the ⌘P interception, and any future caller:
    // no print of a document mid-rewrite (REQ-PAP-120 / DET-PAP-092 6).
    if (!current || printFrame || selectedTurnActive()) return;
    if (!await settleInlineEdits()) return;
    const css = document.getElementById('design-style').textContent;
    const head = '<!doctype html><html><head><meta charset="utf-8">' +
      // REQ-PAP-388: printing uses the web fonts already loaded for this document.
      designStyleTag(webFonts.css(css)) +
      // Chrome (unlike Safari) drops background graphics when printing by
      // default, so designs whose headings are a gradient clipped to the text
      // (background-clip:text + transparent fill, e.g. Aurora/Nebula) print the
      // headline INVISIBLE, and coloured panels lose their fills. Force exact
      // colour reproduction so the printout matches the on-screen document.
      '<style>html{-webkit-print-color-adjust:exact;print-color-adjust:exact}</style>' +
      '</head><body data-papyrus-body>' + webFonts.html(currentBody);
    // DET-PAP-041: WKWebView does not present window.print() from a sandboxed
    // srcdoc frame. The Papyrus window exposes papyrusPrint and prints this
    // same standalone HTML itself. A default-browser session keeps the iframe.
    const hostPrint = window.webkit && window.webkit.messageHandlers &&
      window.webkit.messageHandlers.papyrusPrint;
    if (hostPrint) {
      try {
        hostPrint.postMessage(head + '</body></html>');
        status(t('docactions.printOpening', { title: current.title }));
        return;
      } catch (err) { /* fall through to the iframe printer */ }
    }
    const frame = document.createElement('iframe');
    printFrame = frame;
    frame.setAttribute('sandbox', 'allow-scripts allow-modals');
    // Off-screen but with a real size so the document lays out and any live
    // component initializes before print; print media picks the paper size.
    frame.style.cssText = 'position:fixed;left:-10000px;top:0;width:900px;height:1200px;border:0';
    frame.srcdoc = head +
      '<scr' + 'ipt>window.addEventListener("load",function(){' +
      // A tick after load so live components (charts, calculators) have painted.
      'setTimeout(function(){try{window.focus();}catch(e){}window.print();},80);});' +
      'window.addEventListener("afterprint",function(){' +
      'parent.postMessage({type:"papyrus-print-done"},"*");});' +
      '</scr' + 'ipt></body></html>';
    const cleanup = () => {
      if (printFrame !== frame) return;
      window.removeEventListener('message', onMsg);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('focus', onReturn);
      clearTimeout(fallback);
      printFrame = null;
      frame.remove();
      // The print frame focuses ITSELF to print (a cross-origin sandboxed frame
      // may only call its own print()); hand focus back to the editor so the
      // header controls (email, print, …) respond to the very next click.
      // Without this the chrome could stay unresponsive after the print dialog
      // closed until the fallback fired (REQ-PAP-045/048 regression).
      try { window.focus(); } catch (e) { /* focus is best-effort */ }
    };
    const onMsg = e => {
      if (e.source === frame.contentWindow && e.data && e.data.type === 'papyrus-print-done') cleanup();
    };
    // afterprint is unreliable across browsers (hence onMsg above may never
    // arrive); the editor window regaining focus once the print dialog closes
    // is the robust teardown signal. Only act on a focus that FOLLOWS the blur
    // the dialog caused, so we never tear the frame down before it has printed.
    let dialogOpened = false;
    const onBlur = () => { dialogOpened = true; };
    const onReturn = () => { if (dialogOpened) cleanup(); };
    window.addEventListener('message', onMsg);
    window.addEventListener('blur', onBlur);
    window.addEventListener('focus', onReturn);
    // Last-resort cap for browsers that neither fire afterprint nor blur/focus.
    const fallback = setTimeout(cleanup, 120000);
    status(t('docactions.printOpening', { title: current.title }));
    document.body.appendChild(frame);
  }
  headerHooks.print = printDoc;

  // Redirect the browser's native print shortcut (⌘P / Ctrl+P) to our
  // document-only print, so the platform never prints the whole editor page
  // (REQ-PAP-048). With no document open there is nothing to print — we still
  // swallow the shortcut so the chrome is never sent to the printer.
  window.addEventListener('keydown', e => {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && (e.key === 'p' || e.key === 'P')) {
      e.preventDefault();
      printDoc();
    }
  });

  // ---- Always-live canvas (DET-PAP-009 3/3a, DD-019) ----
  // DET-PAP-188: direct image drops live inside the opaque canvas because it
  // alone owns rendered geometry. Render-only ids follow tools::annotate's
  // missing-id counter; the server binds them to the captured document ETag.
  const IMAGE_DROP_HELPER =
    "(function(){" +
    "var own=document.currentScript,cursor=0,marker=null,last=null;" +
    "addEventListener('message',function(e){if(e.source!==parent||e.data?.type!=='papyrus-inline-addresses'||!Array.isArray(e.data.entries))return;e.data.entries.forEach(function(item){var nodes=document.querySelectorAll('[data-papyrus-anchor=\"'+String(item.anchor).replace(/[^a-f0-9]/g,'')+'\"]');if(nodes.length===1&&/^p[0-9]+$/.test(item.id))nodes[0].setAttribute('data-pid',item.id);});});" +
    "var all=[].slice.call(document.body.querySelectorAll('*'));" +
    "for(var i=0;i<all.length;i++){var n=all[i];if(n===own)break;" +
    // DET-PAP-188 / issue #1021: injected inline-editor chrome is never numbered.
    "if(n.matches('script[data-papyrus-editor-helper]')||n.closest('[data-papyrus-inline-editor]'))continue;" +
    "if(!n.hasAttribute('data-pid')){cursor++;n.setAttribute('data-pid','p'+cursor);}}" +
    "function clear(){if(marker)marker.remove();marker=null;last=null;}" +
    "function blocks(){return [].slice.call(document.body.querySelectorAll('[data-pid]')).map(function(n){" +
    "var r=n.getBoundingClientRect(),d=0,p=n.parentElement;while(p&&p!==document.body){d++;p=p.parentElement;}" +
    "return {id:n.getAttribute('data-pid'),display:getComputedStyle(n).display,depth:d,rect:{left:r.left,right:r.right,top:r.top,bottom:r.bottom,width:r.width,height:r.height}};});}" +
    "function paint(point){clear();last=PapyrusImageDrop.nearestImageDropBoundary(blocks(),point.clientX,point.clientY);" +
    "if(!last.marker)return;marker=document.createElement('div');marker.setAttribute('data-papyrus-image-drop-marker','');marker.setAttribute('aria-hidden','true');" +
    "marker.style.cssText='position:fixed;z-index:2147483643;height:3px;background:__ACCENT__;pointer-events:none;box-shadow:0 0 0 1px __ACCENT_INK__';" +
    "marker.style.top=(last.marker.top-1)+'px';marker.style.left=last.marker.left+'px';marker.style.width=last.marker.width+'px';" +
    "var notch=document.createElement('span');notch.style.cssText='position:absolute;left:0;top:-5px;width:0;height:0;border-top:6px solid transparent;border-bottom:6px solid transparent;border-left:9px solid __ACCENT__';marker.appendChild(notch);document.body.appendChild(marker);}" +
    "function files(e){return e.dataTransfer&&Array.from(e.dataTransfer.types||[]).indexOf('Files')>=0;}" +
    "document.addEventListener('dragover',function(e){if(!files(e))return;e.preventDefault();" +
    "if(!PapyrusImageDrop.dragDecision(e.dataTransfer).ok){e.dataTransfer.dropEffect='none';clear();return;}e.dataTransfer.dropEffect='copy';paint(e);});" +
    "document.addEventListener('dragleave',function(e){if(!e.relatedTarget)clear();});" +
    "document.addEventListener('keydown',function(e){if(e.key==='Escape')clear();});" +
    "document.addEventListener('drop',function(e){if(!files(e))return;e.preventDefault();var descriptor=last||PapyrusImageDrop.nearestImageDropBoundary(blocks(),e.clientX,e.clientY);var dropped=Array.from(e.dataTransfer.files||[]);clear();parent.postMessage({type:'papyrus-image-drop',files:dropped,descriptor:descriptor},'*');});" +
    "window.addEventListener('pagehide',clear);" +
    "})();";
  const HISTORY_SHORTCUT_HELPER =
    "(function(){var available={undo:false,redo:false};window.addEventListener('message',function(e){if(e.source===parent&&e.data&&e.data.type==='papyrus-history-state')available={undo:!!e.data.undo,redo:!!e.data.redo};});" +
    "document.addEventListener('keydown',function(e){" +
    "var n=e.target;if(!n||e.defaultPrevented||e.altKey||n.closest('input,textarea,select,button,[contenteditable]:not([contenteditable=\"false\"]),dialog'))return;" +
    "var k=String(e.key||'').toLowerCase(),direction=k==='z'&&!e.shiftKey?'undo':((k==='z'&&e.shiftKey)||(k==='y'&&!e.shiftKey)?'redo':null);if((e.metaKey||e.ctrlKey)&&direction&&available[direction]){e.preventDefault();parent.postMessage({type:'papyrus-history-shortcut',key:e.key,metaKey:e.metaKey,ctrlKey:e.ctrlKey,shiftKey:e.shiftKey,altKey:e.altKey},'*');}});})();";

  // The comment helper runs INSIDE the frame: hover affordance, comment box,
  // and a postMessage back to the editor. It suspends while the body carries
  // data-papyrus-streaming (set during dialog turns).
  const COMMENT_HELPER =
    "(function(){" +
    "var externalSelection=!!(window.PapyrusCommentOptions&&window.PapyrusCommentOptions.externalSelection);var reviewMode=__REVIEW_MODE__,commentsEnabled=!window.PapyrusCommentOptions||window.PapyrusCommentOptions.enabled!==false,composerEnabled=true,boxFor=null;" +
    "var Signal=window.PapyrusSignal;" +
    // REQ-PAP-387 / DET-PAP-383 (issue #1486): the Comment button and box are
    // Signal anatomy (toolbar button, toolbar and compose panels, integrated
    // field). Every declaration references a design token; the app's token
    // values are set on these chrome roots only, never on the authored document
    // (the same route as the inline editing toolbar, issue #1146). Inline
    // styles outrank any document rule: a real document shipped
    // `svg { display:block }`.
    "var chromeTokens=JSON.parse('__COMMENT_TOKENS__');" +
    "function tokens(el){for(var k in chromeTokens)el.style.setProperty(k,chromeTokens[k]);}" +
    "var PANEL='display:flex;align-items:center;gap:var(--space-hairline);box-sizing:border-box;margin:0;inset:auto;padding:var(--space-hairline);border:0;border-radius:var(--radius-control);background:var(--overlay-surface);box-shadow:none;color:var(--control-context-content-primary);-webkit-backdrop-filter:var(--overlay-blur);backdrop-filter:var(--overlay-blur);font-family:var(--font-ui);font-size:var(--type-control);line-height:var(--line-solid);text-align:start;letter-spacing:normal;text-transform:none;font-style:normal;';" +
    "var BUTTON='display:inline-flex;align-items:center;justify-content:center;gap:var(--space-hairline);box-sizing:border-box;min-height:var(--control-icon-size);margin:0;padding:0 var(--space-related);border:var(--stroke-structural) solid transparent;border-radius:var(--radius-control);background:transparent;color:var(--control-context-content-secondary);font:inherit;font-weight:var(--weight-regular);white-space:nowrap;text-transform:none;letter-spacing:normal;cursor:pointer;';" +
    "var ICON='display:block;flex:none;width:var(--icon-control-size);height:var(--icon-control-size);fill:currentColor;';" +
    "function toolbarButton(text,symbol,act,title){var b=Signal.button({text:text,variant:'toolbar',leadingSymbol:symbol,attributes:Object.assign({'data-act':act},title?{'data-action-tooltip':title}:{})});b.style.cssText=BUTTON;b.querySelector('svg').style.cssText=ICON;" +
    "b.addEventListener('mouseenter',function(){b.style.background='var(--control-context-surface-recessed)';});b.addEventListener('mouseleave',function(){b.style.background='transparent';});" +
    "b.addEventListener('focus',function(){var visible=true;try{visible=b.matches(':focus-visible');}catch(_){}if(visible){b.style.outline='var(--stroke-emphasis) solid var(--focus)';b.style.outlineOffset='var(--focus-offset)';}});b.addEventListener('blur',function(){b.style.removeProperty('outline');b.style.removeProperty('outline-offset');});return b;}" +
    "var btn=toolbarButton('__COMMENT_PILL_TEXT__','comment','comment','__COMMENT_PILL_TITLE__');" +
    "var pill=Signal.floatingPanel({presentation:'toolbar',role:'toolbar',attributes:{'aria-label':'__COMMENT_PILL_TITLE__','data-papyrus-comment-ui':'button'},content:btn});" +
    "pill.hidden=false;pill.style.cssText=PANEL+'position:fixed;z-index:2147483646;width:max-content;display:none';tokens(pill);" +
    "document.body.appendChild(pill);" +
    "function tokenLength(el,name){return parseFloat(getComputedStyle(el).getPropertyValue(name))||0;}" +
    "var hover=null,hoverStyle=null,chosen=null,chosenStyle=null,chosenHtml='',commentBoxOpen=false,lastRaw=null;" +
    // The affordance is the HIGHLIGHT: hovering a block outlines exactly what a
    // comment would attach to. The pill floats just ABOVE the block's top-right
    // corner (in the gap between blocks) so it never sits on top of the text.
    "function restoreStyle(n,value){if(!n)return;if(value===null)n.removeAttribute('style');else n.setAttribute('style',value);}" +
    "function unhighlight(){if(hover)restoreStyle(hover,hoverStyle);hover=null;hoverStyle=null;pill.style.display='none';}" +
    "window.addEventListener('papyrus-inline-activate',unhighlight);" +
    // Outline `n` and float the pill above its top-right corner. Shared by the
    // pointer path and the Alt keydown/keyup re-run so widening re-frames in place.
    "function place(n){unhighlight();hover=n;hoverStyle=n.getAttribute('style');" +
    "n.style.outline='__FRAME_STROKE__ solid __ACCENT__';n.style.outlineOffset='__FRAME_OFFSET__';n.style.borderRadius='__FRAME_RADIUS__';" +
    "var r=n.getBoundingClientRect();" +
    "pill.style.display='flex';var pb=pill.getBoundingClientRect(),gap=tokenLength(pill,'--space-related');var t=r.top-pb.height-gap;if(t<gap)t=Math.max(gap,r.top+gap);" +
    "pill.style.top=t+'px';" +
    "pill.style.left=Math.max(gap,Math.min(window.innerWidth-pb.width-gap,r.right-pb.width))+'px';}" +
    // Target choice is delegated to the shared, unit-tested comment-scope module
    // (DET-PAP-031, REQ-PAP-056): the nearest block-level content element under
    // the pointer at any nesting depth, or null for blank space / body / a bare
    // non-content node. `widen` (Alt) climbs one block level to the containing unit.
    "function refresh(raw,widen){" +
    "if(!commentsEnabled||!raw||!window.PapyrusCommentScope)return;" +
    "if(raw.closest&&raw.closest('[data-papyrus-inline-editor],[data-papyrus-inline-active]')){unhighlight();return;}" +
    "if(document.body.hasAttribute('data-papyrus-streaming')||commentBoxOpen)return;" +
    "if(raw===pill||pill.contains(raw))return;" +
    "var n=PapyrusCommentScope.pickCommentTarget(raw,document.body,function(el){return getComputedStyle(el).display;},widen);" +
    // Blank space (a gap between blocks) resolves to null — KEEP the current
    // selection rather than clearing it, so the pointer can travel to the pill
    // across the gap without the highlight vanishing (the reported "selection
    // changes on the way to the button"). Only a different concrete block
    // retargets; Enter opens the box without any travel at all.
    "if(!n){return;}" +
    "if(n===hover||(!widen&&hover&&n.contains(hover)))return;" +
    "place(n);}" +
    "document.addEventListener('mouseover',function(e){if(externalSelection)return;lastRaw=e.target;refresh(e.target,e.altKey);});" +
    // Re-run the last resolution when Alt is pressed/released while the frame has
    // focus, so the outline widens/narrows without moving the mouse. Holding Alt
    // and nudging the pointer works regardless (mouseover carries e.altKey).
    "document.addEventListener('keydown',function(e){if(e.key==='Alt')refresh(lastRaw,true);});" +
    "document.addEventListener('keyup',function(e){if(e.key==='Alt')refresh(lastRaw,false);});" +
    // Open the comment box for the current selection. Reached three ways: click
    // the pill, press Enter while the frame has focus, or the parent forwarding
    // Enter (papyrus-open-comment) when the pointer is over the canvas but focus
    // is still in the editor page — so the user never has to travel to the pill.
    // DD-105: the digest answers "do the words still say this", so it is taken
    // over normalized text — whitespace collapsed, trimmed. Re-indenting,
    // re-tagging or restyling a passage must not read as a revision, and a
    // changed word must. The superseded design hashed the element's serialized
    // markup, which is a re-serialisation of a live DOM rather than the
    // document, so the page's own behaviour and Papyrus's own injected chrome
    // changed it without a word changing (issue #312).
    "function normText(n){return String((n&&(n.innerText||n.textContent))||'').split(/\\s+/).filter(Boolean).join(' ');}" +
    // Captured review context is bounded by the store's 4 KiB limit measured in
    // UTF-8 BYTES (src/reviews.rs MAX_CONTEXT_BYTES), not UTF-16 code units:
    // a plain .slice(0,4096) counts characters, so a long multibyte passage
    // (e.g. German umlauts, 2 bytes each) sails past the char cap yet exceeds
    // 4096 bytes and the server rejects it (issue #219). byteClip truncates on
    // a whole-code-point boundary so we never split a character or a surrogate
    // pair, and never emit more bytes than the server accepts.
    "function byteClip(s,max){s=String(s);var enc=new TextEncoder();if(enc.encode(s).length<=max)return s;var out='',used=0,chars=Array.from(s);for(var i=0;i<chars.length;i++){var n=enc.encode(chars[i]).length;if(used+n>max)break;out+=chars[i];used+=n;}return out;}" +
    // Context must also be non-empty: a text-less target (image, spacer, empty
    // block) trims to '' → 0 bytes → below the store's minimum of 1. Fall back
    // to the element's own labels, then a bracketed tag name, so anchoring a
    // comment to any element always yields a valid, meaningful snippet.
    "function targetContext(n){var t=(n.innerText||n.textContent||'').trim();if(!t&&n.getAttribute){t=(n.getAttribute('alt')||n.getAttribute('aria-label')||n.getAttribute('title')||'').trim();}if(!t)t='['+((n.tagName||'element').toLowerCase())+']';return byteClip(t,4096);}" +
    "function rectBox(n){var r=n.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height};}" +
    "function currentEvidence(){if(externalSelection&&chosen&&chosen.__commentSelection)return chosen.__commentSelection.evidence;var n=chosen,path=[];while(n&&n!==document.body&&path.length<65){path.unshift(Array.prototype.indexOf.call(n.parentNode.childNodes,n));n=n.parentNode;}var quote=Array.from(chosen?(chosen.textContent||''):'').slice(0,8000).join(''),r=chosen?chosen.getBoundingClientRect():{x:0,y:0,width:0,height:0};return {anchorId:chosen&&chosen.id||'',anchorPath:path,startOffset:0,endOffset:Array.from(quote).length,quotedText:quote,bounds:{x:r.x,y:r.y,width:r.width,height:r.height}};}" +
    "function postRect(){if(!commentBoxOpen||!chosen)return;var rect=(externalSelection&&chosen.__commentSelection&&chosen.__commentSelection.evidence&&chosen.__commentSelection.evidence.bounds)?{left:chosen.__commentSelection.evidence.bounds.x,top:chosen.__commentSelection.evidence.bounds.y,right:chosen.__commentSelection.evidence.bounds.x+chosen.__commentSelection.evidence.bounds.width,bottom:chosen.__commentSelection.evidence.bounds.y+chosen.__commentSelection.evidence.bounds.height,width:chosen.__commentSelection.evidence.bounds.width,height:chosen.__commentSelection.evidence.bounds.height}:rectBox(chosen);if(window.PapyrusCommentOptions&&typeof window.PapyrusCommentOptions.onRect==='function')window.PapyrusCommentOptions.onRect(rect);else parent.postMessage({type:'papyrus-comment-rect',rect:rect},'*');}" +
    "function closeCommentBox(){cancelOpenBoxFor();if(chosen)restoreStyle(chosen,chosenStyle);chosen=null;chosenStyle=null;chosenHtml='';commentBoxOpen=false;hover=null;hoverStyle=null;boxFor=null;if(externalSelection)dispatchEvent(new CustomEvent('papyrus-selection-lock',{detail:null}));}" +
    "window.addEventListener('papyrus-comment-close-internal',closeCommentBox);window.addEventListener('scroll',postRect,{passive:true});window.addEventListener('resize',postRect);" +
    "function openBox(initialText){" +
    "if((!commentsEnabled&&!boxFor)||!composerEnabled||!hover||commentBoxOpen)return;chosen=hover;chosenStyle=hoverStyle;" +
    "if(reviewMode){reviewStyled.forEach(function(item){if(item.node===chosen)chosenStyle=item.style;});clearReviewDecorations();}" +
    // Strip the hover highlight BEFORE snapshotting outerHTML so the target sent
    // to the model is the clean element, not one carrying our outline styles.
    "restoreStyle(chosen,chosenStyle);chosenHtml=externalSelection&&chosen.__commentSelection?chosen.__commentSelection.target:chosen.outerHTML;" +
    "chosen.style.outline='__FRAME_STROKE__ solid __ACCENT__';chosen.style.outlineOffset='__FRAME_OFFSET__';chosen.style.borderRadius='__FRAME_RADIUS__';" +
    "commentBoxOpen=true;pill.style.display='none';" +
    "if(externalSelection)dispatchEvent(new CustomEvent('papyrus-selection-lock',{detail:chosen.__commentSelection.evidence.anchorPath}));" +
    "var rect=(externalSelection&&chosen.__commentSelection&&chosen.__commentSelection.evidence&&chosen.__commentSelection.evidence.bounds)?{left:chosen.__commentSelection.evidence.bounds.x,top:chosen.__commentSelection.evidence.bounds.y,right:chosen.__commentSelection.evidence.bounds.x+chosen.__commentSelection.evidence.bounds.width,bottom:chosen.__commentSelection.evidence.bounds.y+chosen.__commentSelection.evidence.bounds.height,width:chosen.__commentSelection.evidence.bounds.width,height:chosen.__commentSelection.evidence.bounds.height}:rectBox(chosen);" +
    "var anchor=(!externalSelection&&chosen.getAttribute)?(chosen.getAttribute('data-papyrus-anchor')||''):'';" +
    "var openPayload={type:'papyrus-comment-open',target:chosenHtml,anchor:anchor,tag:(!externalSelection&&chosen.tagName)?String(chosen.tagName).toLowerCase():'',quote:normText(chosen),target_text:reviewMode?normText(chosen):'',context:reviewMode?targetContext(chosen):'',rect:rect,reviewMode:!!reviewMode,box_for:boxFor||null,initial_text:typeof initialText==='string'?initialText:'',externalSelection:!!externalSelection,evidence:currentEvidence()};" +
    "if(window.PapyrusCommentOptions&&typeof window.PapyrusCommentOptions.onOpen==='function')window.PapyrusCommentOptions.onOpen(openPayload);else parent.postMessage(openPayload,'*');" +
    "}" +
    "btn.onclick=function(){openBox();};" +
    "if(externalSelection){var selectionProxy=document.createElement('div');selectionProxy.setAttribute('data-comment-selection-proxy','');selectionProxy.style.cssText='position:fixed;pointer-events:none;z-index:2147483645;display:none';document.body.appendChild(selectionProxy);window.PapyrusCommentSelection={offer:function(record){if(!commentsEnabled||!record||!record.evidence)return;var rect=record.evidence.bounds;if(!rect)return;if(chosen&&JSON.stringify(chosen.__commentSelection.evidence.anchorPath)!==JSON.stringify(record.evidence.anchorPath))return;if(!chosen)unhighlight();var n=selectionProxy;n.style.display='block';n.style.left=rect.x+'px';n.style.top=rect.y+'px';n.style.width=rect.width+'px';n.style.height=rect.height+'px';if(chosen){chosen.__commentSelection.evidence.bounds=rect;postRect();return;}n.__commentSelection=record;place(n);},open:openBox};}" +
    // A nested browsing context owns the pointer once it enters the map/video,
    // so events from inside it cannot reach this document's hover listener.
    // Give every embed an editor-only bordered shell that selects the embed with
    // the ONE shared hover pill. The shell lives only in srcdoc; openBox snapshots
    // the clean embed itself, so the shell is never persisted or sent to the model.
    "function installEmbedShells(){if(externalSelection)return;" +
    "var nodes=[].slice.call(document.querySelectorAll('iframe,video,audio,object,embed'));" +
    "nodes.forEach(function(n){if(n.parentElement&&n.parentElement.hasAttribute('data-papyrus-embed-shell'))return;" +
    "var shell=document.createElement('span');shell.setAttribute('data-papyrus-embed-shell','');" +
    "shell.style.cssText='display:inline-block;position:relative;max-width:100%;box-sizing:border-box;padding:3px;border:2px solid __LINE__;border-radius:4px;line-height:0;vertical-align:top';" +
    "var width=n.getAttribute('width');if(width&&/%$/.test(width))shell.style.width=width;" +
    "n.parentNode.insertBefore(shell,n);shell.appendChild(n);" +
    "shell.addEventListener('mouseover',function(){if(commentsEnabled&&composerEnabled&&!document.body.hasAttribute('data-papyrus-streaming')&&!commentBoxOpen)place(n);});" +
    "});}" +
    "installEmbedShells();" +
    // Enter opens the box for the current selection (frame-focused path). Ignore
    // it inside a form field and while the box is already open (so typing works).
    "document.addEventListener('keydown',function(e){" +
    "if(!commentsEnabled||!composerEnabled||e.defaultPrevented||e.key!=='Enter'||!hover||commentBoxOpen)return;" +
    "var tg=e.target;if(tg&&(tg.tagName==='INPUT'||tg.tagName==='TEXTAREA'||tg.tagName==='SELECT'||tg.tagName==='BUTTON'||tg.isContentEditable))return;" +
    "e.preventDefault();openBox();});" +
    // The editor page forwards Enter here when focus is in the chrome, not the
    // frame — accepted only from our own parent window.
    "function hex(bytes){return [].map.call(new Uint8Array(bytes),function(b){return b.toString(16).padStart(2,'0');}).join('');}" +
    "var reviewDecorations=[],reviewStyled=[],reviewOverlayGeneration=0,reviewAnchorNodes={},openBoxForTimer=null,openBoxForGen=0;" +
    "function cancelOpenBoxFor(){openBoxForGen++;if(openBoxForTimer){clearTimeout(openBoxForTimer);openBoxForTimer=null;}}" +
    "function clearReviewDecorations(){reviewDecorations.forEach(function(item){item.pin.remove();});reviewDecorations=[];reviewStyled.forEach(function(item){restoreStyle(item.node,item.style);});reviewStyled=[];}" +
    "function setComposerEnabled(enabled){composerEnabled=!!enabled;if(!composerEnabled){unhighlight();if(!commentBoxOpen){if(chosen)restoreStyle(chosen,chosenStyle);chosen=null;chosenStyle=null;chosenHtml='';}}}" +
    "function openBoxFor(commentId,text,attempt){if(boxFor===commentId&&commentBoxOpen)return;if(!attempt){cancelOpenBoxFor();if(commentBoxOpen)closeCommentBox();}else if(commentBoxOpen)return;var item=reviewDecorations.find(function(entry){return entry.commentId===commentId;});var node=(item&&item.node)||reviewAnchorNodes[commentId]||null;if(!node||!node.isConnected){if((attempt||0)<10){var gen=openBoxForGen;openBoxForTimer=setTimeout(function(){if(gen!==openBoxForGen)return;openBoxForTimer=null;openBoxFor(commentId,text,(attempt||0)+1);},120);}return;}hover=node;hoverStyle=node.getAttribute('style');boxFor=commentId;var wasComposer=composerEnabled;composerEnabled=true;openBox(text);composerEnabled=wasComposer;}" +
    "function setCommentsEnabled(enabled){commentsEnabled=!!enabled;if(commentsEnabled)return;unhighlight();clearReviewDecorations();cancelOpenBoxFor();if(window.PapyrusCommentOptions&&window.PapyrusCommentOptions.preserveDraft&&commentBoxOpen)return;closeCommentBox();lastRaw=null;}" +
    "function positionReviewPins(){reviewDecorations.forEach(function(item){var r=item.node.getBoundingClientRect();item.pin.style.top=Math.max(2,r.top+window.scrollY+6)+'px';item.pin.style.left=Math.max(2,r.right+window.scrollX-30)+'px';});}" +
    // DET-PAP-139: resolution is a lookup of the durable anchor and nothing
    // else, so no DOM mutation can detach a comment from its passage. The
    // digest only chooses between 'unchanged' and 'revised'; when it cannot be
    // computed (crypto.subtle is absent outside a secure context) the passage
    // is still found and the state degrades to 'anchored' rather than costing
    // the reader the comment. More than one match cannot arise from any write
    // path (tools::anchor re-mints duplicates) and is treated as none rather
    // than resolved to a guess.
    "async function inspectReview(c,index){var nodes=[];try{nodes=[].slice.call(document.querySelectorAll('[data-papyrus-anchor=\"'+CSS.escape(String((c.target&&c.target.anchor)||''))+'\"]'));}catch(_){}" +
    "if(nodes.length!==1)return {comment:c,index:index,node:null,state:'removed',target_html:null};" +
    "var node=nodes[0],state='anchored',targetHtml=node.outerHTML;" +
    "if(window.crypto&&crypto.subtle){try{var digest=hex(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(normText(node))));state=(digest===c.target.content_digest)?'unchanged':'revised';}catch(_){}}" +
    "return {comment:c,index:index,node:node,state:state,target_html:targetHtml};}" +
    "async function renderReviewOverlay(comments){var gen=++reviewOverlayGeneration;clearReviewDecorations();var results=await Promise.all((comments||[]).map(inspectReview));if(gen!==reviewOverlayGeneration)return;clearReviewDecorations();reviewAnchorNodes={};results.forEach(function(result){var c=result.comment,state=result.state;if(result.node){reviewAnchorNodes[String(c.comment_id)]=result.node;var number=c.number||result.index+1;reviewStyled.push({node:result.node,style:result.node.getAttribute('style')});result.node.style.outline='2px solid __INFO__';result.node.style.outlineOffset='3px';result.node.style.backgroundColor='__INFO_SOFT__';var pin=document.createElement('span');pin.textContent=String(number);pin.setAttribute('role','note');pin.setAttribute('aria-label','__COMMENT_NUMBER_LABEL__'.replace('__N__',number));pin.style.cssText='position:absolute;z-index:2147483645;display:grid;place-items:center;width:24px;height:24px;border-radius:50%;background:__INFO__;color:__INFO_INK__;border:2px solid __INFO_INK__;font:700 12px -apple-system,sans-serif;line-height:1;box-sizing:border-box;pointer-events:none;box-shadow:0 1px 4px rgba(0,0,0,.22);transition:transform .18s ease,box-shadow .18s ease';document.body.appendChild(pin);reviewDecorations.push({pin:pin,node:result.node,commentId:c.comment_id});}parent.postMessage({type:'papyrus-review-resolution',comment_id:c.comment_id,state:state,target_html:result.target_html},'*');});positionReviewPins();}" +
    "function focusReview(commentId){var item=reviewDecorations.find(function(entry){return entry.commentId===commentId;});if(!item)return;item.node.scrollIntoView({behavior:'smooth',block:'center'});item.pin.style.transform='scale(1.35)';item.pin.style.boxShadow='0 0 0 5px __INFO_SOFT__,0 2px 8px rgba(0,0,0,.3)';setTimeout(function(){item.pin.style.transform='';item.pin.style.boxShadow='0 1px 4px rgba(0,0,0,.22)';},900);}" +
    // DET-PAP-061: committed-edit reveal. Targets are document-order element
    // indices (data-pid is stripped before the body reaches this frame, so ids
    // cannot be used). Emphasis is an inline outline plus a side marker — the
    // marker is a shape cue, so the reveal never depends on colour alone, and
    // neither touches the target's layout or the document's bytes.
    "var revealGeneration=0,revealMarked=[],revealPins=[];" +
    "function clearReveal(){revealPins.forEach(function(p){p.remove();});revealPins=[];revealMarked.forEach(function(item){restoreStyle(item.node,item.style);});revealMarked=[];}" +
    "function positionRevealPins(){revealPins.forEach(function(p){var r=p.__node.getBoundingClientRect();p.style.top=(r.top+window.scrollY)+'px';p.style.left=Math.max(2,r.left+window.scrollX-12)+'px';p.style.height=Math.max(14,r.height)+'px';});}" +
    // Chrome this helper injected is not document content and can never be a
    // reveal target; a stale index must degrade to nothing, not throw.
    "function revealable(n){return !!n&&n!==pill&&!pill.contains(n)&&n.tagName!=='SCRIPT'&&revealPins.indexOf(n)<0;}" +
    "function revealChanges(data){" +
    "var gen=data.generation||0;" +
    // A later generation has already painted: this message is stale.
    "if(gen<revealGeneration)return 0;" +
    "revealGeneration=gen;clearReveal();" +
    "var all=document.body.querySelectorAll('*');var nodes=[];" +
    "(data.targets||[]).forEach(function(i){var n=all[i];if(revealable(n)&&nodes.indexOf(n)<0)nodes.push(n);});" +
    "if(!nodes.length&&data.fallback!==null&&data.fallback!==undefined){var f=all[data.fallback];if(revealable(f))nodes.push(f);}" +
    "var behavior=data.reduced?'auto':'smooth';" +
    // Document-level fallback: nothing exact survived, so show the top rather
    // than emphasize an arbitrary block.
    "if(!nodes.length){window.scrollTo({top:0,behavior:behavior});return 0;}" +
    // One scroll per generation, to the first target in document order.
    "nodes[0].scrollIntoView({block:'nearest',inline:'nearest',behavior:behavior});" +
    "nodes.forEach(function(n){revealMarked.push({node:n,style:n.getAttribute('style')});" +
    "n.style.outline='__FRAME_STROKE__ solid __ACCENT__';n.style.outlineOffset='__FRAME_OFFSET__';n.style.borderRadius='__FRAME_RADIUS__';" +
    "var pin=document.createElement('span');pin.setAttribute('aria-hidden','true');pin.setAttribute('data-papyrus-reveal-pin','');pin.__node=n;" +
    "pin.style.cssText='position:absolute;z-index:2147483644;width:4px;border-radius:2px;background:__ACCENT__;pointer-events:none;box-shadow:0 0 0 1px rgba(0,0,0,.12)';" +
    "document.body.appendChild(pin);revealPins.push(pin);});" +
    "positionRevealPins();" +
    // The expiry closure captures its own generation, so a stale timer cannot
    // erase a newer reveal.
    "setTimeout(function(){if(revealGeneration===gen)clearReveal();},2500);" +
    "return nodes.length;}" +
    "window.addEventListener('resize',function(){positionReviewPins();positionRevealPins();});window.addEventListener('scroll',function(){positionReviewPins();positionRevealPins();},{passive:true});" +
    // The reveal is independent of comment mode, so it is handled before the
    // commentsEnabled guard.
    // A reveal arriving before this frame's layout has settled would scroll
    // against zero-sized rects and land nowhere — probe the first resolvable
    // target and briefly defer application (and the acknowledgement, so the
    // parent's retry contract still holds) until it has real geometry.
    "function revealWhenLaidOut(data,tries){" +
    "var all=document.body.querySelectorAll('*');var probe=null;" +
    "(data.targets||[]).some(function(i){if(all[i]){probe=all[i];return true;}return false;});" +
    "if(!probe&&data.fallback!==null&&data.fallback!==undefined)probe=all[data.fallback];" +
    // Not merely a nonzero height: mid-load an element can report a height
    // while every position is still collapsing toward the top, and a scroll
    // computed then lands nowhere. Geometry is ready when two consecutive
    // samples agree.
    "var top=probe?probe.getBoundingClientRect().top:0;" +
    "var settling=probe&&(probe.getBoundingClientRect().height===0||data.__sample===undefined||Math.abs(data.__sample-top)>0.5);" +
    "if(settling&&tries>0){data.__sample=top;setTimeout(function(){revealWhenLaidOut(data,tries-1);},50);return;}" +
    "var n=revealChanges(data);" +
    "parent.postMessage({type:'papyrus-reveal-done',generation:data.generation,revealed:n},'*');}" +
    "parent.postMessage({type:'papyrus-box-request'},'*');" +
    "function renderHelperOccupancy(jobs){document.querySelectorAll('[data-helper-occupancy]').forEach(function(n){n.remove();});(jobs||[]).forEach(function(job){(job.anchors||[]).forEach(function(a){var host=document.querySelector('[data-papyrus-anchor=\"'+String(a).replace(/\"/g,'')+'\"]');if(!host)return;var note=document.createElement('span');note.setAttribute('data-helper-occupancy','');note.setAttribute('role','note');note.textContent=job.name||'Helper';note.style.cssText='display:inline-block;margin-left:0.4em;padding:0.05em 0.4em;border-radius:999px;font:600 11px -apple-system,sans-serif;background:var(--signal-info-soft,#dbeafe);color:var(--signal-info-ink,#1e3a8a);vertical-align:middle;pointer-events:none;';host.appendChild(note);});});}" +
    "function focusAnchor(anchor){if(!anchor)return;var targetNode=null;try{targetNode=document.querySelector('[data-papyrus-anchor=\"'+CSS.escape(String(anchor))+'\"]');}catch(_){}if(!targetNode)return;targetNode.scrollIntoView({behavior:'smooth',block:'center'});var prior=targetNode.getAttribute('style');targetNode.style.outline='__FRAME_STROKE__ solid __ACCENT__';targetNode.style.outlineOffset='__FRAME_OFFSET__';targetNode.style.borderRadius='__FRAME_RADIUS__';setTimeout(function(){restoreStyle(targetNode,prior);},1200);}" +
    "window.addEventListener('message',function(e){if(e.source!==window.parent||!e.data)return;if(e.data.type==='papyrus-comment-close'){closeCommentBox();return;}if(e.data.type==='papyrus-comment-focus'){focusAnchor(e.data.anchor);return;}if(e.data.type==='papyrus-reveal-changes'){revealWhenLaidOut(e.data,10);return;}if(e.data.type==='papyrus-comments-enabled'){setCommentsEnabled(e.data.enabled);return;}if(e.data.type==='papyrus-composer-enabled'){setComposerEnabled(e.data.enabled);return;}if(e.data.type==='papyrus-helper-occupancy'){renderHelperOccupancy(e.data.jobs||[]);return;}if(!commentsEnabled)return;if(e.data.type==='papyrus-open-comment'){if(e.data.comment_id)openBoxFor(String(e.data.comment_id),e.data.text);else openBox();}if(e.data.type==='papyrus-review-overlay')renderReviewOverlay(e.data.comments||[]);if(e.data.type==='papyrus-review-focus')focusReview(e.data.comment_id);});" +
    "document.addEventListener('click',function(e){" +
    "var a=e.target&&e.target.closest?e.target.closest('a[href],a[*|href]'):null;" +
    "if(!a)return;" +
    "var href=(a.getAttribute('href')||a.getAttribute('xlink:href')||'').trim();" +
    // A link carrying `download` is a save, not a navigation, so it is left
    // entirely alone — the browser handles it under allow-downloads. Without
    // this the interception below swallows the click first, and the grant is
    // worthless: a document offering a file (issue #135's second failure)
    // typically points at a blob: URL, which is exactly what the final branch
    // refuses. Found by the scenario, not by reading.
    "if(a.hasAttribute('download'))return;" +
    // In-page fragment (#toc): scroll WITHIN the frame. Default behavior can't be
    // trusted here — a srcdoc frame inherits the parent editor's base URL, so a
    // bare '#id' resolves to http://127.0.0.1:<port>/#id and would navigate the
    // frame to the app root (a blank nested editor). Scroll manually instead.
    "if(href.charAt(0)==='#'){e.preventDefault();" +
    "var fid=href.slice(1);" +
    "if(!fid){window.scrollTo({top:0,behavior:'smooth'});return;}" +
    "var tgt=null;try{tgt=document.getElementById(decodeURIComponent(fid));}catch(_){tgt=document.getElementById(fid);}" +
    "if(tgt&&tgt.scrollIntoView){tgt.scrollIntoView({behavior:'smooth',block:'start'});}" +
    "return;}" +
    "if(/^(mailto:|tel:|https?:)/i.test(href)){" +
    "e.preventDefault();" +
    "if(reviewMode){refuse('__REFUSED_LINK__');return;}" +
    "window.open(new URL(href,document.baseURI).href,'_blank','noopener');" + // allow-popups: new context, no opener
    // Anything else must not navigate the frame — but a refusal the reader
    // cannot see is the defect of issue #135, not a safeguard, so say so.
    "}else{e.preventDefault();refuse('__REFUSED_LINK__');}" +
    "});" +
    // DD-126: `allow-forms` is withheld deliberately, because a submission
    // navigates the frame and a document that can replace the author's words
    // with a foreign page inside the editor is a spoofing surface. The browser
    // refuses it in silence; Papyrus owns the refusal instead.
    //
    // Not through a `submit` listener, which is the obvious way and does not
    // work: the form submission algorithm checks the sandbox flag and returns
    // *before* firing the event, so nothing is ever dispatched. That silence is
    // precisely issue #135. So the attempt is recognised at the control that
    // would have started it, in the bubble phase — after the document's own
    // handlers, and only when none of them claimed the click, so a <button>
    // used as an ordinary JS control inside a form is not accused of anything.
    // A form with no `action` is not trying to send anywhere and is left alone.
    "function submitControl(el){return el&&el.closest?" +
    "el.closest('button:not([type]),button[type=\"submit\"],input[type=\"submit\"],input[type=\"image\"]'):null;}" +
    "function sending(el){var f=el&&(el.form||(el.closest?el.closest('form'):null));" +
    "return !!(f&&f.getAttribute('action'));}" +
    "document.addEventListener('click',function(e){" +
    "if(e.defaultPrevented)return;" +
    "var c=submitControl(e.target);" +
    "if(c&&sending(c))refuse('__REFUSED_FORM__');" +
    "});" +
    // Enter in a field is the other way a person submits a form.
    "document.addEventListener('keydown',function(e){" +
    "if(e.key!=='Enter'||e.defaultPrevented)return;" +
    "if(e.target&&e.target.form&&sending(e.target))refuse('__REFUSED_FORM__');" +
    "});" +
    // The notice is one element the helper owns, styled entirely inline so no
    // document rule can hide, move or restyle it — the same rule the pill and
    // the comment box follow, and for the same reason.
    "var refusalTimer=null;" +
    "function refuse(text){" +
    "var n=document.getElementById('papyrus-refusal');" +
    "if(!n){n=document.createElement('div');n.id='papyrus-refusal';" +
    "n.setAttribute('role','status');" +
    "n.style.cssText='position:fixed;left:50%;bottom:24px;transform:translateX(-50%);z-index:2147483647;" +
    "max-width:32rem;margin:0;padding:10px 14px;border-radius:10px;border:1px solid __LINE__;" +
    "background:__PANEL__;color:__INK__;font:14px/1.4 system-ui,sans-serif;text-align:center;" +
    "box-shadow:0 6px 24px rgba(0,0,0,.18);white-space:normal';" +
    "document.body.appendChild(n);}" +
    "n.textContent=text;n.style.display='block';" +
    "if(refusalTimer)clearTimeout(refusalTimer);" +
    "refusalTimer=setTimeout(function(){n.style.display='none';},6000);" +
    "}" +
    "})();";

  // The frame has no i18n runtime, so its user-visible strings are resolved
  // HERE and interpolated into the generated helper source. frameText escapes
  // for the helper's single-quoted JS string literals; frameHtml additionally
  // escapes markup for values that land in innerHTML/attributes.
  function frameText(key, params) {
    return t(key, params).replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\r?\n/g, '\\n');
  }
  function frameHtml(key, params) {
    return t(key, params)
      .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;')
      .replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\r?\n/g, '\\n');
  }

  // REQ-PAP-387 / DET-PAP-383 (issue #1486, DD-185): the design tokens the
  // comment chrome references, with the app's current values (palette, mode).
  const COMMENT_CHROME_TOKENS = Object.freeze(['--space-hairline', '--space-related', '--radius-control',
    '--overlay-surface', '--overlay-blur', '--control-context-content-primary', '--control-context-content-secondary',
    '--control-context-surface-recessed', '--font-ui', '--type-control',
    '--line-solid', '--weight-regular', '--control-icon-size', '--icon-control-size',
    '--stroke-structural', '--stroke-emphasis', '--focus', '--focus-offset']);
  function commentTokens(view = window) {
    const style = view.getComputedStyle(view.document.body);
    return Object.fromEntries(COMMENT_CHROME_TOKENS.map(name => [name, style.getPropertyValue(name).trim()]));
  }
  function frameToken(name) {
    return getComputedStyle(document.body).getPropertyValue(name).trim();
  }

  function themedCommentHelper(options = {}) {
    // DD-022: bake the CURRENT app tokens into the injected helper — no
    // hardcoded colors reach the document frame.
    const tok = getComputedStyle(document.documentElement);
    const reviewMode = options.reviewMode === undefined ? isReceivedDocument() : options.reviewMode;
    const commentColor = tok.getPropertyValue(reviewMode ? '--info' : '--primary').trim() || (reviewMode ? '#26619c' : '#4d8dff');
    const commentInk = tok.getPropertyValue(reviewMode ? '--on-info' : '--on-primary').trim() || '#fff';
    return COMMENT_HELPER
      .replaceAll('__REVIEW_MODE__', String(reviewMode))
      .replaceAll('__ACCENT__', commentColor)
      .replaceAll('__ACCENT_INK__', commentInk)
      .replaceAll('__INFO__', tok.getPropertyValue('--info').trim() || '#26619c')
      .replaceAll('__INFO_INK__', tok.getPropertyValue('--on-info').trim() || '#fff')
      .replaceAll('__INFO_SOFT__', tok.getPropertyValue('--info-soft').trim() || '#dbe5f0')
      .replaceAll('__PANEL__', tok.getPropertyValue('--panel-2').trim() || '#fff')
      .replaceAll('__LINE__', tok.getPropertyValue('--line').trim() || '#ccc')
      .replaceAll('__INK__', tok.getPropertyValue('--ink').trim() || '#222')
      .replaceAll('__COMMENT_TOKENS__', JSON.stringify(commentTokens()).replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/</g, '\\u003c'))
      .replaceAll('__FRAME_STROKE__', frameToken('--inline-frame-stroke'))
      .replaceAll('__FRAME_OFFSET__', frameToken('--inline-frame-offset'))
      .replaceAll('__FRAME_RADIUS__', frameToken('--inline-frame-radius'))
      .replaceAll('__COMMENT_PILL_TEXT__', frameText('review.commentPill'))
      .replaceAll('__COMMENT_PILL_TITLE__', frameText('review.commentPillTitle'))
      .replaceAll('__COMMENT_NUMBER_LABEL__', frameText('review.commentNumber', { number: '__N__' }))
      .replaceAll('__REFUSED_LINK__', frameText('canvas.refusedLink'))
      .replaceAll('__REFUSED_FORM__', frameText('canvas.refusedForm'));
  }

  // DET-PAP-061: the change set from the terminal committed event, held until
  // the canvas has actually rendered the committed body. Intermediate streaming
  // paints never set it, so they never scroll.
  let pendingReveal = null;
  let revealGeneration = 0;

  // Run `fn` after the next paint, or shortly anyway if there will not be one.
  // A hidden tab never paints, so a bare requestAnimationFrame is deferred
  // indefinitely: a turn finishing in a background tab would strand its reveal
  // and then fire it on return, scrolling the document long after the edit.
  // The timeout bounds that; whichever arrives first wins, and `fn` runs once.
  function afterNextPaint(fn) {
    let ran = false;
    const once = () => { if (!ran) { ran = true; fn(); } };
    requestAnimationFrame(once);
    setTimeout(once, 100);
  }

  // The reveal in flight, until the frame acknowledges it. Held rather than
  // fired once: during a turn the streaming paints and the final re-render are
  // both in flight, so a stale load can fire `onload` for a frame that is about
  // to be replaced. Posting there loses the marks with that document, and its
  // reply arrives when `contentWindow` is already the new frame, so the origin
  // check drops it. Retrying against whatever frame is current when the timer
  // fires converges on the settled one.
  let activeReveal = null;

  function postActiveReveal() {
    if (!activeReveal || !canvasEl.contentWindow) return;
    const reduced = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    try {
      canvasEl.contentWindow.postMessage({
        type: 'papyrus-reveal-changes',
        generation: activeReveal.generation,
        targets: Array.isArray(activeReveal.data.targets) ? activeReveal.data.targets : [],
        fallback: activeReveal.data.fallback === undefined ? null : activeReveal.data.fallback,
        reduced,
      }, '*');
    } catch (err) {
      console.warn('[papyrus] reveal post failed', err);
    }
  }

  // Presentation only: a failure here can never affect the committed edit, and
  // nothing about it touches the document's bytes.
  function flushPendingReveal() {
    if (!pendingReveal || !canvasEl.contentWindow) return;
    const data = pendingReveal;
    pendingReveal = null;
    revealGeneration += 1;
    activeReveal = { data, generation: revealGeneration, tries: 0 };
    const attempt = () => {
      // A newer reveal supersedes this one; an acknowledged one is done.
      if (!activeReveal || activeReveal.generation !== revealGeneration) return;
      if (activeReveal.tries >= 4) { activeReveal = null; return; }
      activeReveal.tries += 1;
      postActiveReveal();
      setTimeout(attempt, 250);
    };
    afterNextPaint(attempt);
  }

  // DET-PAP-072: inspections awaiting a frame reply, by request id. An edit
  // earlier in the same turn resets the canvas srcdoc, so the frame is often
  // mid-reload when the request arrives and has no listener attached yet — a
  // single post is silently dropped and the model waits out the whole server
  // timeout. Retry until the frame answers, then stop.
  const openInspections = new Map();
  let canvasInspectGeneration = 0;

  function replyInspection(documentId, requestId, payload) {
    if (!openInspections.has(requestId)) return;
    openInspections.delete(requestId);
    const send = (retried) => {
      api('/documents/' + documentId + '/canvas-inspections/' + requestId, {
        method: 'POST',
        body: JSON.stringify(payload),
      }).catch(err => {
        if (!retried && !(err && (err.status === 400 || err.status === 404))) {
          setTimeout(() => send(true), 250);
          return;
        }
        console.warn('[papyrus] inspection reply failed', err);
      });
    };
    send(false);
  }

  function requestInspection(ev) {
    const targetGeneration = Number(canvasEl?.dataset?.inspectGeneration) || canvasRenderGeneration || 0;
    openInspections.set(ev.request_id, { documentId: ev.document_id, minGeneration: targetGeneration });
    let tries = 0;
    const attempt = () => {
      if (!openInspections.has(ev.request_id)) return;
      // The document was closed or switched: that is genuinely unanswerable.
      if (!canvasEl.contentWindow || !current || current.id !== ev.document_id) {
        replyInspection(ev.document_id, ev.request_id, { error: 'canvas_unavailable' });
        return;
      }
      // Bounded so a wedged frame reports honestly instead of hanging until the
      // server's own timeout.
      if (tries >= 48) {
        replyInspection(ev.document_id, ev.request_id, { error: 'timed_out' });
        return;
      }
      tries += 1;
      try {
        canvasEl.contentWindow.postMessage({
          type: 'papyrus-inspect',
          request_id: ev.request_id,
          min_generation: targetGeneration,
          action: ev.action,
          id: ev.id,
          index: ev.index,
          position: ev.position,
        }, '*');
      } catch (err) {
        console.warn('[papyrus] inspection post failed', err);
      }
      setTimeout(attempt, 250);
    };
    attempt();
  }

  // DET-PAP-453: live canvas screenshot requests awaiting a frame scroll/settle
  // and native host snapshot.
  const openScreenshots = new Map();

  function replyScreenshotError(documentId, requestId, error) {
    if (!openScreenshots.has(requestId)) return;
    openScreenshots.delete(requestId);
    api('/documents/' + documentId + '/canvas-screenshots/' + requestId, {
      method: 'POST',
      body: JSON.stringify({ error }),
    }).catch(err => console.warn('[papyrus] screenshot error reply failed', err));
  }

  function visibleCanvasRect() {
    if (!canvasEl) return null;
    const box = canvasEl.getBoundingClientRect();
    const left = Math.max(0, box.left);
    const top = Math.max(0, box.top);
    const right = Math.min(window.innerWidth, box.right);
    const bottom = Math.min(window.innerHeight, box.bottom);
    const width = right - left;
    const height = bottom - top;
    if (!Number.isFinite(width) || !Number.isFinite(height) || width < 1 || height < 1) {
      return null;
    }
    return { x: left, y: top, width, height };
  }

  function requestScreenshot(ev) {
    const targetGeneration = Number(canvasEl?.dataset?.inspectGeneration) || canvasRenderGeneration || 0;
    openScreenshots.set(ev.request_id, { documentId: ev.document_id, action: ev.action, minGeneration: targetGeneration });
    let tries = 0;
    const frameAction = ev.action === 'capture' ? 'inspect' : ev.action;
    const attempt = () => {
      if (!openScreenshots.has(ev.request_id)) return;
      if (!canvasEl.contentWindow || !current || current.id !== ev.document_id) {
        replyScreenshotError(ev.document_id, ev.request_id, 'canvas_unavailable');
        return;
      }
      if (tries >= 48) {
        replyScreenshotError(ev.document_id, ev.request_id, 'canvas_unavailable');
        return;
      }
      tries += 1;
      try {
        canvasEl.contentWindow.postMessage({
          type: 'papyrus-inspect',
          request_id: ev.request_id,
          min_generation: targetGeneration,
          action: frameAction,
          id: ev.id,
          index: ev.index,
          position: ev.position,
        }, '*');
      } catch (err) {
        console.warn('[papyrus] screenshot inspect post failed', err);
      }
      setTimeout(attempt, 250);
    };
    attempt();
  }

  /**
   * The canvas sandbox token set (DD-126).
   *
   * The two boundaries are the absences: no `allow-same-origin`, so the frame
   * stays on an opaque origin and cannot reach this page, its token or its
   * storage; and no `allow-top-navigation` in any form, so a document cannot
   * navigate the window out from under the reader. `allow-forms` is absent for
   * a third reason — a submission navigates the frame, and a document that can
   * replace the author's words with a foreign page inside the editor chrome is
   * a spoofing surface. The helper refuses submissions visibly instead.
   *
   * The escape token follows provenance: the author's own document may open a
   * web link as an ordinary page, a received one may not open anything outside
   * the sandbox (issue #126 item 5). Kept as a pure function of that one fact
   * so what is granted can be read in one place.
   */
  // What any document may do: run, offer a file, take the pointer. None of
  // these interrupt the reader, spawn popups, or reach past the frame.
  const CANVAS_SANDBOX = 'allow-scripts allow-downloads allow-pointer-lock';
  // What only the author's own document may do: interrupt them with a modal,
  // open external links in a popup window, and open a context outside the sandbox.
  // DD-027 rejected `allow-modals` on the permanent canvas precisely because
  // untrusted content could raise prompts unprompted; that objection is met
  // by whose document it is rather than by refusing everyone, which is what
  // left issue #135's Reset all doing nothing at all.
  const CANVAS_OWN = ' allow-modals allow-popups allow-popups-to-escape-sandbox';
  function canvasSandbox(received) {
    return received ? CANVAS_SANDBOX : CANVAS_SANDBOX + CANVAS_OWN;
  }

  // ---- Document state (DET-PAP-160, REQ-PAP-175) ----
  // What the reader entered is content of the document (DD-128), carried in one
  // <script type="application/json" data-papyrus-state> element. These three
  // functions are the client's half of that element; the server's half is
  // tools::state_json / set_state_json, and they must agree byte for byte —
  // including the < escape, which is the one thing a JSON serializer does
  // not do and the only thing standing between a state value containing
  // "</script>" and an element closed by its own content.
  const STATE_OPEN_RE = /<script[^>]*\sdata-papyrus-state(?=[\s=/>])[^>]*>/i;
  const STATE_DEBOUNCE_MS = 600;
  const STATE_BOOT_ATTRIBUTE = 'data-papyrus-state-booting';

  // The canvas deliberately has an opaque origin, so its viewport and focus
  // cannot be read from the editor DOM. Keep that ephemeral view state in the
  // parent through a narrow source-checked message bridge instead. It is never
  // document content or browser/server storage (DET-PAP-160, issue #687).
  const canvasViews = new Map();
  const CANVAS_VIEW_HELPER =
    "(function(){" +
    "var documentId=__DOCUMENT_ID__,armed=false,queued=false,initialInteraction=false;" +
    "function pathFor(node){if(!node||node===document.body||node===document.documentElement)return null;if(node.id){var id=String(node.id);return id.length<=256?{id:id}:null;}var parts=[];while(node&&node!==document.body&&parts.length<12){var tag=String(node.localName||'').toLowerCase();if(!tag||tag.length>64)return null;var n=1,s=node;while((s=s.previousElementSibling))if(String(s.localName||'').toLowerCase()===tag)n++;parts.unshift(tag+':nth-of-type('+n+')');node=node.parentElement;}var path=parts.join('>');return path&&path.length<=1024?{path:path}:null;}" +
    "function position(){var root=document.documentElement,body=document.body;var height=Math.max(root?root.scrollHeight:0,body?body.scrollHeight:0);var range=Math.max(0,height-window.innerHeight);return range?Math.max(0,Math.min(1,window.scrollY/range)):0;}" +
    "function topVisibleAnchor(){if(typeof document.querySelectorAll!=='function')return null;var els=document.querySelectorAll('h1,h2,h3,h4,h5,h6,p,li,section,article,div[id],tr,pre,blockquote,figure,table');for(var i=0;i<els.length;i++){var n=els[i],r=n.getBoundingClientRect();if(r.bottom>4&&r.height>0){var p=pathFor(n);if(p)return {path:p,offset:r.top};}}return null;}" +
    "function publish(){if(!armed)return;queued=false;var payload={type:'papyrus-canvas-view',document_id:documentId,position:position(),focus:pathFor(document.activeElement)};if(typeof document.querySelectorAll==='function'){payload.y=window.scrollY;var a=topVisibleAnchor();if(a)payload.anchor=a;}parent.postMessage(payload,'*');}" +
    "function queue(){if(!armed){initialInteraction=true;return;}if(queued)return;queued=true;requestAnimationFrame(publish);}" +
    "function findFocus(value){if(!value||typeof value!=='object')return null;if(typeof value.id==='string')return document.getElementById(value.id);if(typeof value.path==='string')try{return document.querySelector(value.path);}catch(e){return null;}return null;}" +
    "function restore(data){var value=Number(data&&data.position);if(!Number.isFinite(value))value=0;value=Math.max(0,Math.min(1,value));var rawY=(data&&typeof data.y==='number')?data.y:NaN;var anchor=data&&data.anchor;var staged=Boolean(data&&data.staged);requestAnimationFrame(function(){requestAnimationFrame(function(){if(!armed&&initialInteraction){armed=true;publish();if(staged)parent.postMessage({type:'papyrus-canvas-restored',document_id:documentId},'*');return;}var root=document.documentElement,body=document.body;var height=Math.max(root?root.scrollHeight:0,body?body.scrollHeight:0);var maxScroll=Math.max(0,height-window.innerHeight);var y=Number.isFinite(rawY)?Math.max(0,Math.min(rawY,maxScroll)):value*maxScroll;if(anchor&&anchor.path){var anchorEl=findFocus(anchor.path);if(anchorEl){var anchorTop=anchorEl.getBoundingClientRect().top+window.scrollY;var anchorOffset=Number(anchor.offset);if(!Number.isFinite(anchorOffset))anchorOffset=0;y=Math.max(0,Math.min(anchorTop-anchorOffset,maxScroll));}}window.scrollTo(0,y);var target=findFocus(data&&data.focus);if(target&&typeof target.focus==='function')try{target.focus({preventScroll:true});}catch(e){target.focus();}window.scrollTo(0,y);armed=true;publish();if(staged)requestAnimationFrame(function(){parent.postMessage({type:'papyrus-canvas-restored',document_id:documentId},'*');});});});}" +
    "window.addEventListener('message',function(e){if(e.source!==window.parent||!e.data||e.data.type!=='papyrus-canvas-restore')return;restore(e.data);});" +
    "window.addEventListener('scroll',queue,{passive:true});window.addEventListener('focusin',function(){if(!armed){initialInteraction=true;return;}publish();});" +
    "window.addEventListener('load',function(){parent.postMessage({type:'papyrus-canvas-ready',document_id:documentId},'*');});" +
    "})();";

  function themedCanvasViewHelper(documentId) {
    return CANVAS_VIEW_HELPER.replace('__DOCUMENT_ID__', () => JSON.stringify(String(documentId || '')));
  }

  // REQ-PAP-461 / DET-PAP-485 (issue #2204): forward zoom shortcuts, Ctrl/Cmd+wheel,
  // and pinch gestures from #canvas (both editable and received documents).
  const ZOOM_INPUT_HELPER =
    "(function(){" +
    "var touchPinch=null,gestureActive=false;" +
    "function dist(t){var dx=t[0].clientX-t[1].clientX,dy=t[0].clientY-t[1].clientY;return Math.hypot(dx,dy);}" +
    "document.addEventListener('keydown',function(e){" +
    "if(e.defaultPrevented||e.altKey||!(e.metaKey||e.ctrlKey))return;" +
    "var k=String(e.key||''),c=String(e.code||''),act=null;" +
    "if(k==='+'||k==='='||c==='Equal'||c==='NumpadAdd')act='in';" +
    "else if(k==='-'||k==='_'||c==='Minus'||c==='NumpadSubtract')act='out';" +
    "else if(k==='0'||c==='Digit0'||c==='Numpad0')act='reset';" +
    "if(act){e.preventDefault();parent.postMessage({type:'papyrus-canvas-zoom',action:act},'*');}" +
    "});" +
    "window.addEventListener('wheel',function(e){" +
    "if(e.defaultPrevented||!(e.ctrlKey||e.metaKey))return;" +
    "e.preventDefault();parent.postMessage({type:'papyrus-canvas-zoom',action:'wheel',deltaY:e.deltaY},'*');" +
    "},{passive:false});" +
    "window.addEventListener('gesturestart',function(e){e.preventDefault();gestureActive=true;parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-start'},'*');},{passive:false});" +
    "window.addEventListener('gesturechange',function(e){if(!gestureActive)return;e.preventDefault();parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch',scale:e.scale},'*');},{passive:false});" +
    "window.addEventListener('gestureend',function(e){if(!gestureActive)return;e.preventDefault();gestureActive=false;parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-end'},'*');},{passive:false});" +
    "window.addEventListener('touchstart',function(e){if(e.touches&&e.touches.length===2){var d=dist(e.touches);if(d>0){touchPinch={start:d};parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-start'},'*');}}else if(touchPinch){touchPinch=null;parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-end'},'*');}},{passive:true});" +
    "window.addEventListener('touchmove',function(e){if(!touchPinch||!e.touches||e.touches.length!==2)return;var d=dist(e.touches);if(d>0){e.preventDefault();parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch',scale:d/touchPinch.start},'*');}},{passive:false});" +
    "window.addEventListener('touchend',function(e){if(touchPinch&&(!e.touches||e.touches.length<2)){touchPinch=null;parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-end'},'*');}},{passive:true});" +
    "window.addEventListener('touchcancel',function(){if(touchPinch){touchPinch=null;parent.postMessage({type:'papyrus-canvas-zoom',action:'pinch-end'},'*');}},{passive:true});" +
    "})();";

  function applyDocumentZoom(zoom = (current && typeof currentDocumentZoom === 'function' ? currentDocumentZoom() : 1)) {
    const stage = el('canvas-stage');
    if (!stage) return;
    const normalized = typeof PapyrusDocumentZoom !== 'undefined' ? PapyrusDocumentZoom.normalize(zoom) : 1;
    const pct = Math.round(normalized * 100);
    stage.dataset.zoom = String(normalized);
    stage.dataset.zoomPercent = String(pct);
    if (pct === 100) {
      delete stage.dataset.zoomed;
      stage.style.removeProperty('--document-zoom');
    } else {
      stage.dataset.zoomed = 'true';
      stage.style.setProperty('--document-zoom', String(normalized));
    }
  }

  const FIND_HELPER =
    "(function(){" +
    "var currentQuery='',currentGeneration=0,findOpen=false,activeIndex=-1,currentRanges=[],observer=null,mutTimer=null,ignoreMut=false;" +
    "var SKIP_TAGS=/^(SCRIPT|STYLE|TEMPLATE|NOSCRIPT|TITLE|IFRAME|OBJECT|EMBED|AUDIO|VIDEO|CANVAS|INPUT|TEXTAREA|SELECT|OPTION|DEFS|DESC|METADATA|CLIPPATH|MASK|PATTERN|FILTER|SYMBOL)$/;" +
    "var BLOCK_TAGS=/^(ADDRESS|ARTICLE|ASIDE|BLOCKQUOTE|BODY|CAPTION|CENTER|DD|DETAILS|DIALOG|DIV|DL|DT|FIELDSET|FIGCAPTION|FIGURE|FOOTER|FORM|H[1-6]|HEADER|HGROUP|LEGEND|LI|MAIN|MENU|NAV|OL|P|PRE|SEARCH|SECTION|SUMMARY|TABLE|TBODY|TD|TFOOT|TH|THEAD|TR|UL|TEXT)$/;" +
    "var CHROME_SEL='[data-papyrus-comment-ui],[data-papyrus-reveal-pin],[data-papyrus-inline-editor],[data-papyrus-reader-view],[data-papyrus-image-drop-marker],[data-helper-occupancy],#papyrus-tooltip,#papyrus-refusal,[data-papyrus-share-banner],[data-papyrus-find-overlay]';" +
    "var BLOCK_DISPLAY={block:1,flex:1,grid:1,'list-item':1,'table-cell':1,'table-row':1,'table-caption':1,table:1};" +
    "function ensureStyle(){if(document.querySelector('style[data-papyrus-find-style]'))return;var st=document.createElement('style');st.setAttribute('data-papyrus-find-style','');" +
    "st.appendChild(document.createTextNode('::highlight(papyrus-find){background-color:__FIND_MATCH_BG__;color:__FIND_MATCH_INK__;}::highlight(papyrus-find-active){background-color:__FIND_ACTIVE_BG__;color:__FIND_ACTIVE_INK__;}[data-papyrus-find-overlay]{position:absolute;inset:0 auto auto 0;width:0;height:0;overflow:visible;pointer-events:none;z-index:2147483640;}.papyrus-find-rect{position:absolute;background-color:__FIND_MATCH_BG__;opacity:0.45;border-radius:2px;pointer-events:none;}.papyrus-find-rect--active{background-color:__FIND_ACTIVE_BG__;opacity:0.45;}'));" +
    "(document.head||document.documentElement).appendChild(st);}" +
    "function isNodeVisible(textNode,probe){" +
    "var el=textNode.parentElement;if(!el||el===document.body.parentElement)return false;" +
    "if(el.closest&&el.closest(CHROME_SEL))return false;" +
    "var svg=el.closest&&el.closest('svg');if(svg&&!el.closest('text,tspan,textPath,foreignObject'))return false;" +
    "var cur=el,inClosedDetails=false;" +
    "while(cur&&cur!==document.body.parentElement){" +
    "if(SKIP_TAGS.test(String(cur.tagName||'').toUpperCase()))return false;" +
    "if(cur.hasAttribute&&cur.hasAttribute('hidden'))return false;" +
    "var p=cur.parentElement;" +
    "if(p&&p.tagName==='DETAILS'&&!p.open){var firstSum=p.querySelector('summary');if(!(cur.tagName==='SUMMARY'&&cur===firstSum))inClosedDetails=true;}" +
    "var cs=getComputedStyle(cur);" +
    "if(cs.display==='none'||cs.visibility==='hidden'||cs.visibility==='collapse'||cs.contentVisibility==='hidden')return false;" +
    "cur=p;" +
    "}" +
    "if(!inClosedDetails&&/\\S/.test(textNode.data)){probe.selectNodeContents(textNode);if(probe.getClientRects().length===0)return false;}" +
    "return true;" +
    "}" +
    "function collectSegments(){" +
    "var nodes=[],segments=[];if(!document.body)return {nodes:nodes,segments:segments};" +
    "var walker=document.createTreeWalker(document.body,4),probe=document.createRange(),blockIds=new WeakMap(),nextBlock=1;" +
    "function blockIdFor(el){var cur=el;while(cur&&cur!==document.body.parentElement){var tag=String(cur.tagName||'').toUpperCase();if(BLOCK_TAGS.test(tag)||BLOCK_DISPLAY[getComputedStyle(cur).display]){var id=blockIds.get(cur);if(!id){id=nextBlock++;blockIds.set(cur,id);}return id;}cur=cur.parentElement;}return 0;}" +
    "for(var n=walker.nextNode();n;n=walker.nextNode()){" +
    "if(!n.data||!n.data.length||!isNodeVisible(n,probe))continue;" +
    "var idx=nodes.length;nodes.push(n);segments.push({nodeIndex:idx,blockId:blockIdFor(n.parentElement),text:n.data});" +
    "}" +
    "return {nodes:nodes,segments:segments};" +
    "}" +
    "function clearPaint(){" +
    "if(typeof CSS!=='undefined'&&CSS.highlights){CSS.highlights.delete('papyrus-find');CSS.highlights.delete('papyrus-find-active');}" +
    "var ov=document.querySelector('[data-papyrus-find-overlay]');if(ov)ov.remove();" +
    "}" +
    "function paint(ranges,active){" +
    "clearPaint();if(!ranges.length)return;ensureStyle();" +
    "if(typeof CSS!=='undefined'&&CSS.highlights&&typeof Highlight!=='undefined'){" +
    "var allH=new Highlight();allH.priority=1;for(var i=0;i<ranges.length;i++)allH.add(ranges[i]);CSS.highlights.set('papyrus-find',allH);" +
    "if(active>=0&&ranges[active]){var actH=new Highlight();actH.priority=2;actH.add(ranges[active]);CSS.highlights.set('papyrus-find-active',actH);}" +
    "return;" +
    "}" +
    "if(!document.body)return;" +
    "var host=document.createElement('div');host.setAttribute('data-papyrus-find-overlay','true');host.setAttribute('aria-hidden','true');" +
    "var sx=window.scrollX||0,sy=window.scrollY||0;" +
    "for(var i=0;i<ranges.length;i++){" +
    "var rects=ranges[i].getClientRects();if(!rects||!rects.length)continue;" +
    "for(var j=0;j<rects.length;j++){var r=rects[j];if(r.width<=0||r.height<=0)continue;var d=document.createElement('div');d.className='papyrus-find-rect'+(i===active?' papyrus-find-rect--active':'');d.style.left=(r.left+sx)+'px';d.style.top=(r.top+sy)+'px';d.style.width=r.width+'px';d.style.height=r.height+'px';host.appendChild(d);}" +
    "}" +
    "document.body.appendChild(host);" +
    "}" +
    "function revealAndScroll(range){" +
    "if(!range)return;" +
    "var cur=range.startContainer.nodeType===1?range.startContainer:range.startContainer.parentElement;" +
    "var toOpen=[];" +
    "while(cur&&cur!==document.body.parentElement){" +
    "var p=cur.parentElement;" +
    "if(p&&p.tagName==='DETAILS'&&!p.open){var firstSum=p.querySelector('summary');if(!(cur.tagName==='SUMMARY'&&cur===firstSum))toOpen.push(p);}" +
    "cur=p;" +
    "}" +
    "if(toOpen.length){ignoreMut=true;for(var i=toOpen.length-1;i>=0;i--){toOpen[i].open=true;toOpen[i].setAttribute('data-papyrus-find-opened','true');}setTimeout(function(){ignoreMut=false;},0);}" +
    "var rect=range.getBoundingClientRect();" +
    "if(rect&&(rect.width>0||rect.height>0)){" +
    "var vh=window.innerHeight||document.documentElement.clientHeight||0,vw=window.innerWidth||document.documentElement.clientWidth||0;" +
    "var ty=Math.max(0,(window.scrollY||0)+rect.top-Math.max(48,(vh-rect.height)/2));" +
    "var tx=Math.max(0,(window.scrollX||0)+rect.left-Math.max(24,(vw-rect.width)/2));" +
    "window.scrollTo(tx,ty);" +
    "}" +
    "}" +
    "function postResult(eligible,total,active){parent.postMessage({type:'papyrus-find-result',generation:currentGeneration,query:currentQuery,eligible:eligible,total:total,activeIndex:active},'*');}" +
    "function ensureObserver(){" +
    "if(observer||!document.body||typeof MutationObserver!=='function')return;" +
    "observer=new MutationObserver(function(records){" +
    "if(ignoreMut||!currentQuery)return;" +
    "var relevant=false;" +
    "for(var i=0;i<records.length;i++){var rec=records[i],t=rec.target;if(t&&t.nodeType===1&&t.closest&&t.closest('[data-papyrus-find-overlay]'))continue;if(rec.type==='attributes'&&rec.attributeName==='data-papyrus-find-opened')continue;relevant=true;break;}" +
    "if(!relevant)return;" +
    "clearTimeout(mutTimer);mutTimer=setTimeout(function(){if(currentQuery)evaluate({activeIndex:activeIndex,reveal:false,scroll:false});},120);" +
    "});" +
    "observer.observe(document.body,{subtree:true,childList:true,characterData:true,attributes:true});" +
    "}" +
    "function evaluate(opts){" +
    "var Find=window.PapyrusDocumentFind;if(!Find){clearPaint();postResult(false,0,-1);return;}" +
    "if(Find.queryLength(currentQuery)<Find.MIN_QUERY_CHARS){currentRanges=[];activeIndex=-1;clearPaint();postResult(false,0,-1);return;}" +
    "var col=collectSegments(),res=Find.findMatches(col.segments,currentQuery);" +
    "if(!res.eligible){currentRanges=[];activeIndex=-1;clearPaint();postResult(false,0,-1);return;}" +
    "var ranges=[];" +
    "for(var i=0;i<res.matches.length;i++){" +
    "var m=res.matches[i],sn=col.nodes[m.startNode],en=col.nodes[m.endNode];if(!sn||!en)continue;" +
    "try{var r=document.createRange();r.setStart(sn,m.startOffset);r.setEnd(en,m.endOffset);ranges.push(r);}catch(_){}" +
    "}" +
    "currentRanges=ranges;" +
    "if(!ranges.length){activeIndex=-1;clearPaint();ensureObserver();postResult(true,0,-1);return;}" +
    "var nextIdx=(typeof opts.activeIndex==='number'&&opts.activeIndex>=0&&opts.activeIndex<ranges.length)?opts.activeIndex:0;" +
    "activeIndex=nextIdx;" +
    "if(opts.reveal)revealAndScroll(ranges[activeIndex]);" +
    "paint(ranges,activeIndex);" +
    "ensureObserver();" +
    "postResult(true,ranges.length,activeIndex);" +
    "}" +
    "window.addEventListener('message',function(e){" +
    "if(e.source!==window.parent||!e.data)return;" +
    "var d=e.data;" +
    "if(d.type==='papyrus-find-state'){findOpen=Boolean(d.open);return;}" +
    "if(d.type==='papyrus-find-clear'){currentQuery='';currentGeneration=Number(d.generation)||0;if(d.close)findOpen=false;currentRanges=[];activeIndex=-1;clearTimeout(mutTimer);clearPaint();if(observer){observer.disconnect();observer=null;}postResult(false,0,-1);return;}" +
    "if(d.type==='papyrus-find-query'){findOpen=true;currentQuery=String(d.query||'');currentGeneration=Number(d.generation)||0;evaluate({activeIndex:typeof d.activeIndex==='number'?d.activeIndex:0,reveal:d.scroll!==false,scroll:d.scroll!==false});return;}" +
    "if(d.type==='papyrus-find-step'){var Find=window.PapyrusDocumentFind;if(!Find||!currentRanges.length){postResult(Boolean(Find&&Find.queryLength(currentQuery)>=Find.MIN_QUERY_CHARS),0,-1);return;}currentGeneration=Number(d.generation)||currentGeneration;activeIndex=Find.stepIndex(activeIndex,currentRanges.length,d.direction==='prev'?'prev':'next');revealAndScroll(currentRanges[activeIndex]);paint(currentRanges,activeIndex);postResult(true,currentRanges.length,activeIndex);}" +
    "});" +
    "document.addEventListener('keydown',function(e){" +
    "var Find=window.PapyrusDocumentFind;if(!Find)return;" +
    "var act=Find.shortcutAction(e,{findOpen:findOpen});if(!act)return;" +
    "if(act==='close'&&(document.querySelector('[data-papyrus-inline-active]')||document.querySelector('[data-papyrus-comment-ui]')))return;" +
    "e.preventDefault();" +
    "parent.postMessage({type:'papyrus-find-shortcut',action:act},'*');" +
    "});" +
    "})();";

  function themedFindHelper() {
    const tok = getComputedStyle(document.documentElement);
    return FIND_HELPER
      .replaceAll('__FIND_MATCH_BG__', tok.getPropertyValue('--caution-soft').trim() || '#f1e7c4')
      .replaceAll('__FIND_MATCH_INK__', tok.getPropertyValue('--content-primary').trim() || '#1c1814')
      .replaceAll('__FIND_ACTIVE_BG__', tok.getPropertyValue('--primary').trim() || '#8a2b14')
      .replaceAll('__FIND_ACTIVE_INK__', tok.getPropertyValue('--on-primary').trim() || '#ffffff');
  }

  // DET-PAP-072 (issue #1962) / DET-PAP-478 (issue #2115): rendered-document
  // inspection and authored-script diagnostic capture run in a lightweight
  // <head> helper ahead of currentBody, independent of COMMENT_HELPER, Signal
  // chrome construction, and external body scripts.
  const INSPECT_HELPER =
    "(function(){" +
    "var renderGeneration=__RENDER_GENERATION__,bodyLineOffset=Number(__BODY_LINE_OFFSET__)||0,maxElements=40,maxDiagnostics=30,maxMsg=500,maxStack=800,queued=[],diagnostics=[],diagIndex={},diagTotal=0,diagTruncated=false,domReadySettled=document.readyState==='complete';" +
    "function isChromeScript(fn){return typeof fn==='string'&&/(?:^|\\/)(?:image-drop|signal-components|reader-view|action-tooltip|comment-scope|inline-document-editor|document-find)\\.js(?:[?#]|$)/i.test(fn);}" +
    "function trunc(s,n){var t=String(s==null?'':s);if(t.length<=n)return t;return t.slice(0,Math.max(0,n-3))+'...';}" +
    "function fmt(v){" +
    "if(v&&(v instanceof Error||(typeof v==='object'&&typeof v.message==='string'&&typeof v.name==='string'&&typeof v.stack==='string')))return v.message?(v.name+': '+v.message):String(v.name||'Error');" +
    "if(v===null)return 'null';if(v===undefined)return 'undefined';" +
    "var ty=typeof v;if(ty==='string'||ty==='number'||ty==='boolean'||ty==='bigint'||ty==='symbol')return String(v);" +
    "if(ty==='function')return '[Function '+(v.name||'anonymous')+']';" +
    "if(v&&v.nodeType===1&&typeof v.tagName==='string')return '<'+v.tagName.toLowerCase()+(v.id?'#'+v.id:'')+'>';" +
    "try{var j=JSON.stringify(v);if(typeof j==='string')return j;}catch(_){}" +
    "try{return String(v);}catch(_){return '[Unprintable]';}" +
    "}" +
    "function recordDiag(level,kind,message,line,column,stack){" +
    "var msg=trunc(message||kind,maxMsg);" +
    "var ln=(typeof line==='number'&&isFinite(line)&&line>bodyLineOffset)?Math.trunc(line-bodyLineOffset):null;" +
    "var col=(typeof column==='number'&&isFinite(column)&&column>0)?Math.trunc(column):null;" +
    "var st=stack?trunc(stack,maxStack):null;if(!st)st=null;" +
    "diagTotal+=1;" +
    "var key=level+'|'+kind+'|'+msg+'|'+(ln===null?'':ln)+'|'+(col===null?'':col);" +
    "if(Object.prototype.hasOwnProperty.call(diagIndex,key)){diagIndex[key].count+=1;return;}" +
    "if(diagnostics.length>=maxDiagnostics){diagTruncated=true;return;}" +
    "var entry={level:level,kind:kind,message:msg,count:1};" +
    "if(ln!==null)entry.line=ln;if(col!==null)entry.column=col;if(st!==null)entry.stack=st;" +
    "diagIndex[key]=entry;diagnostics.push(entry);" +
    "}" +
    "window.addEventListener('error',function(e){" +
    "if(!e)return;" +
    "if(e.filename&&isChromeScript(e.filename))return;" +
    "var msg=e.message||(e.error?fmt(e.error):'Script error');var st=e.error&&e.error.stack?e.error.stack:null;" +
    "recordDiag('error','exception',msg,e.lineno,e.colno,st);" +
    "});" +
    "window.addEventListener('unhandledrejection',function(e){" +
    "var reason=e?e.reason:undefined;" +
    "var st=reason&&typeof reason==='object'&&typeof reason.stack==='string'?reason.stack:null;" +
    "recordDiag('error','unhandledrejection',fmt(reason),null,null,st);" +
    "});" +
    "if(typeof console!=='undefined'&&console){" +
    "var origErr=typeof console.error==='function'?console.error.bind(console):null;" +
    "var origWarn=typeof console.warn==='function'?console.warn.bind(console):null;" +
    "console.error=function(){var parts=[];for(var i=0;i<arguments.length;i++)parts.push(fmt(arguments[i]));recordDiag('error','console',parts.join(' '),null,null,null);if(origErr)origErr.apply(console,arguments);};" +
    "console.warn=function(){var parts=[];for(var i=0;i<arguments.length;i++)parts.push(fmt(arguments[i]));recordDiag('warn','console',parts.join(' '),null,null,null);if(origWarn)origWarn.apply(console,arguments);};" +
    "}" +
    "function inspectChrome(n){" +
    "if(!n||n.nodeType!==1||n.tagName==='SCRIPT'||n.tagName==='STYLE')return true;" +
    "return !!(n.closest&&n.closest('[data-papyrus-comment-ui],[data-papyrus-reveal-pin],[data-papyrus-inline-editor],[data-papyrus-reader-view],[data-papyrus-image-drop-marker],[data-helper-occupancy],#papyrus-tooltip,#papyrus-refusal,[data-papyrus-find-overlay]'));" +
    "}" +
    "function docRect(n){var r=n.getBoundingClientRect();return {x:r.left+window.scrollX,y:r.top+window.scrollY,width:r.width,height:r.height};}" +
    "function visibleBlocks(){var out=[];if(!document.body)return out;var vh=window.innerHeight,vw=window.innerWidth;" +
    "var all=document.body.querySelectorAll('*');" +
    "for(var k=0;k<all.length;k++){var n=all[k];" +
    "if(inspectChrome(n))continue;" +
    "var r=n.getBoundingClientRect();" +
    "if(r.width<=0||r.height<=0)continue;" +
    "if(r.bottom<0||r.top>vh||r.right<0||r.left>vw)continue;" +
    "var cs=getComputedStyle(n);" +
    "if(cs.display==='inline')continue;" +
    "out.push({node:n,rect:docRect(n),cs:cs,index:k});}" +
    "return out;}" +
    "function measure(clamped,moved){var blocks=visibleBlocks(),total=blocks.length,truncated=total>maxElements;" +
    "var reported=truncated?blocks.slice(0,maxElements):blocks;" +
    "var items=reported.map(function(b,i){" +
    "var clip=b.node.scrollWidth>b.node.clientWidth+1||b.node.scrollHeight>b.node.clientHeight+1;" +
    "var overlaps=[];" +
    "reported.forEach(function(o,j){if(i===j)return;" +
    "var a=b.rect,c=o.rect;" +
    "var dx=Math.min(a.x+a.width,c.x+c.width)-Math.max(a.x,c.x);" +
    "var dy=Math.min(a.y+a.height,c.y+c.height)-Math.max(a.y,c.y);" +
    // Nesting is not overlap: an ancestor always contains its descendants.
    "if(dx>1&&dy>1&&!b.node.contains(o.node)&&!o.node.contains(b.node))overlaps.push(o.index);});" +
    "return {index:b.index,tag:b.node.tagName.toLowerCase(),rect:b.rect," +
    "clipped:clip,overlap_indexes:overlaps," +
    "font:{size:b.cs.fontSize,weight:b.cs.fontWeight,color:b.cs.color}};});" +
    "var out={viewport:{x:window.scrollX,y:window.scrollY,width:window.innerWidth,height:window.innerHeight}," +
    "document_height:document.documentElement.scrollHeight,elements:items,total:total,truncated:truncated,clamped:!!clamped,moved:!!moved};" +
    "if(diagnostics.length){out.script_diagnostics=diagnostics.slice();out.script_diagnostics_total=diagTotal;out.script_diagnostics_truncated=diagTruncated;}" +
    "return out;}" +
    "function runInspect(data){" +
    // Measuring mid-repaint would report a transient state as if it were the
    // committed one.
    "if(!document.body||!document.body.querySelector('*'))return {error:'canvas_painting'};" +
    "try{" +
    "var clamped=false;var before=window.scrollY;" +
    "if(data.action==='scroll_to_index'){" +
    "var everything=document.body.querySelectorAll('*');" +
    "var target=(typeof data.index==='number'&&data.index>=0&&data.index<everything.length)?everything[data.index]:null;" +
    "if(!target||inspectChrome(target))return {error:'unknown_id:'+data.id};" +
    "target.scrollIntoView({block:'start',inline:'nearest',behavior:'auto'});}" +
    "else if(data.action==='scroll_to_position'){" +
    "var max=Math.max(0,document.documentElement.scrollHeight-window.innerHeight);" +
    "var want=data.position==='start'?0:(data.position==='end'?max:parseFloat(data.position)*max);" +
    "if(!isFinite(want))want=0;" +
    "var actual=Math.min(max,Math.max(0,want));" +
    "clamped=Math.abs(actual-want)>0.5;" +
    "window.scrollTo({top:actual,behavior:'auto'});}" +
    "var moved=data.action!=='inspect'&&Math.abs(window.scrollY-before)>1;" +
    "return measure(clamped,moved);}catch(_){return {error:'canvas_unavailable'};}}" +
    "function answer(data){" +
    "var out=runInspect(data);" +
    "parent.postMessage({type:'papyrus-inspect-result',request_id:data.request_id,render_generation:renderGeneration,result:out},'*');" +
    "}" +
    "function booting(){var root=document.documentElement;return !domReadySettled||document.readyState==='loading'||!!(root&&root.hasAttribute('data-papyrus-state-booting'));}" +
    "function flush(){if(booting()||!queued.length)return;var items=queued.splice(0,queued.length);for(var i=0;i<items.length;i++)answer(items[i]);}" +
    "if(document.readyState==='interactive')setTimeout(function(){domReadySettled=true;flush();},0);" +
    "document.addEventListener('DOMContentLoaded',function(){setTimeout(function(){domReadySettled=true;flush();},0);},{once:true});" +
    "window.addEventListener('message',function(e){" +
    "if(e.source!==window.parent||!e.data||e.data.type!=='papyrus-inspect')return;" +
    "if(typeof e.data.min_generation==='number'&&renderGeneration<e.data.min_generation)return;" +
    "if(booting()){" +
    "for(var i=0;i<queued.length;i++)if(queued[i].request_id===e.data.request_id)return;" +
    "queued.push(e.data);if(document.readyState!=='loading')setTimeout(flush,50);return;" +
    "}" +
    "answer(e.data);" +
    "});" +
    "})();";

  function themedInspectHelper(renderGeneration, bodyLineOffset = 0) {
    const value = Number.isFinite(renderGeneration) ? Math.trunc(renderGeneration) : 0;
    const offset = Number.isFinite(bodyLineOffset) && bodyLineOffset > 0 ? Math.trunc(bodyLineOffset) : 0;
    return INSPECT_HELPER
      .replace('__RENDER_GENERATION__', String(value))
      .replace('__BODY_LINE_OFFSET__', String(offset));
  }

  function safeFocusPath(raw) {
    if (!raw || typeof raw !== 'object') return null;
    if (typeof raw.id === 'string' && raw.id.length <= 256) return { id: raw.id };
    if (typeof raw.path === 'string' && raw.path.length <= 1024) return { path: raw.path };
    return null;
  }

  function acceptCanvasView(data) {
    if (!current || data.document_id !== current.id || !Number.isFinite(data.position)) return false;
    const position = Math.max(0, Math.min(1, data.position));
    const y = Number.isFinite(data.y) && data.y >= 0 ? data.y : null;
    const focus = safeFocusPath(data.focus);
    const anchorPath = data.anchor && safeFocusPath(data.anchor.path);
    const anchor = anchorPath ? { path: anchorPath, offset: Number.isFinite(data.anchor.offset) ? data.anchor.offset : 0 } : null;
    canvasViews.set(current.id, { position, y, anchor, focus });
    return true;
  }

  function postCanvasRestore(documentId, targetWindow = null) {
    const target = targetWindow || canvasEl.contentWindow;
    if (!target || !current || current.id !== documentId) return;
    const view = canvasViews.get(documentId) || { position: 0, y: null, anchor: null, focus: null };
    const payload = { type: 'papyrus-canvas-restore', position: view.position, focus: view.focus };
    if (view.y !== null && view.y !== undefined) payload.y = view.y;
    if (view.anchor) payload.anchor = view.anchor;
    if (targetWindow) payload.staged = true;
    target.postMessage(payload, '*');
  }

  /** The raw JSON text a body carries, or '' when it carries no state element. */
  function documentStateText(bodyHtml) {
    const source = String(bodyHtml || '');
    const open = source.match(STATE_OPEN_RE);
    if (!open) return '';
    const start = open.index + open[0].length;
    const end = source.toLowerCase().indexOf('</script>', start);
    return end < 0 ? '' : source.slice(start, end);
  }

  /**
   * The same body with `json` as its state, mirroring tools::set_state_json:
   * rewritten in place when the element exists, inserted as the first node when
   * it does not, and every other byte left exactly where it was. Used to keep
   * the held body in step after a write, so a later re-render is not stale —
   * re-reading the document instead would be a second round trip and would
   * repaint the canvas under a reader who is still typing in it.
   */
  function withDocumentState(bodyHtml, json) {
    const source = String(bodyHtml || '');
    const escaped = String(json).replace(/</g, '\\u003c');
    const open = source.match(STATE_OPEN_RE);
    if (!open) {
      return '<script type="application/json" data-papyrus-state>' + escaped + '</script>' + source;
    }
    const start = open.index + open[0].length;
    const end = source.toLowerCase().indexOf('</script>', start);
    if (end < 0) return source;
    return source.slice(0, start) + escaped + source.slice(end);
  }

  // The in-frame interface. Injected into the srcdoc <head> — before the body,
  // because a document's own script calls this while it loads — and carrying
  // its value inline rather than reading the DOM, because the state element is
  // the body's LAST node and a script above it would query a DOM the element
  // has not been parsed into yet. Both races disappear when the value the
  // editor already holds is embedded (DET-PAP-160).
  const STATE_HELPER =
    "(function(){" +
    "var value=__STATE__;" +
    "if(!value||typeof value!=='object'||Array.isArray(value))value={};" +
    "var interactive=document.readyState!=='loading',root=document.documentElement;" +
    "function ready(){interactive=true;root.removeAttribute('data-papyrus-state-booting');}" +
    "if(!interactive){root.setAttribute('data-papyrus-state-booting','');document.addEventListener('DOMContentLoaded',ready,{once:true});}" +
    "var seq=0,pending={};" +
    // REQ-PAP-405 / DET-PAP-409 (issue #1533): the reader's click hands a
    // request to the document's conversation. The promise answers only
    // whether the turn started: the turn's own changes re-render this frame,
    // so a promise waiting for its end would never settle. The outcome comes
    // back through the state, read on load.
    "var chatSeq=0,chatPending={};" +
    "function chatError(reason){var error=new Error(reason);error.reason=reason;return error;}" +
    "function send(text){" +
    "if(typeof text!=='string'||!text.trim())return Promise.reject(chatError('invalid-text'));" +
    "if(window.parent===window)return Promise.reject(chatError('no-editor'));" +
    "var activation=typeof navigator!=='undefined'&&navigator.userActivation;" +
    "if(!activation||!activation.isActive)return Promise.reject(chatError('no-user-gesture'));" +
    "chatSeq+=1;var id=chatSeq;" +
    "var p=new Promise(function(resolve,reject){chatPending[id]={resolve:resolve,reject:reject};});" +
    "parent.postMessage({type:'papyrus-chat-send',seq:id,text:text},'*');" +
    "return p;}" +
    "function copy(v){try{return JSON.parse(JSON.stringify(v));}catch(e){return {};}}" +
    "function pathOf(v){var p=typeof v==='string'?[v]:(Array.isArray(v)?v.slice():null);" +
    "if(!p||!p.length)return null;for(var i=0;i<p.length;i++)if(typeof p[i]!=='string'||!p[i])return null;return p;}" +
    "function jsonValue(v){try{var encoded=JSON.stringify(v);if(typeof encoded!=='string')return null;" +
    "return {value:JSON.parse(encoded)};}catch(e){return null;}}" +
    "function apply(op,path,next){var target=value;for(var i=0;i<path.length-1;i++){" +
    "if(!target||typeof target!=='object'||Array.isArray(target))return 'state path cannot traverse a non-object value';" +
    "var key=path[i];if(!Object.prototype.hasOwnProperty.call(target,key)){if(op==='delete')return '';Object.defineProperty(target,key,{value:{},writable:true,enumerable:true,configurable:true});}" +
    "else if(!target[key]||typeof target[key]!=='object'||Array.isArray(target[key]))return 'state path cannot traverse a non-object value';" +
    "target=target[key];}" +
    "if(!target||typeof target!=='object'||Array.isArray(target))return 'state path cannot traverse a non-object value';" +
    "if(op==='set')Object.defineProperty(target,path[path.length-1],{value:next,writable:true,enumerable:true,configurable:true});else delete target[path[path.length-1]];return '';}" +
    "function get(){return copy(value);}" +
    "function mutate(op,candidate,next,hasValue){var path=pathOf(candidate);" +
    "if(!path)return Promise.resolve({saved:false,reason:'state path must be a non-empty key or key array'});" +
    "var cloned=null;if(op==='set'){if(!hasValue||(cloned=jsonValue(next))===null)return Promise.resolve({saved:false,reason:'state value must be JSON-serializable'});next=cloned.value;}" +
    "var reason=apply(op,path,next);if(reason)return Promise.resolve({saved:false,reason:reason});" +
    // No bridge means no editor: the plain-browser case, and a refusal the
    // calling script can read rather than a throw or a promise that never
    // settles (REQ-PAP-175).
    "if(window.parent===window)return Promise.resolve({saved:false,reason:'no-editor'});" +
    // CONFORMANCE: REQ-PAP-175 / UT-PAP-206 — startup application is read-only.
    // COUNTEREXAMPLE: a parser-time set() crosses the bridge and rerenders.
    "if(!interactive)return Promise.resolve({saved:false,reason:'initialization'});" +
    "seq+=1;var id=seq;" +
    "var p=new Promise(function(resolve){pending[id]=resolve;});" +
    "var message={type:'papyrus-state-write',seq:id,operation:op,path:path};if(op==='set')message.value=next;" +
    "parent.postMessage(message,'*');" +
    "return p;}" +
    "function set(path,next){return mutate('set',path,next,arguments.length>1);}" +
    "function del(path){return mutate('delete',path,null,true);}" +
    "window.addEventListener('message',function(e){" +
    "if(e.source!==window.parent||!e.data)return;" +
    "if(e.data.type==='papyrus-snapshot-request'&&e.data.requestId){" +
    "var clone=document.body?document.body.cloneNode(true):null,controls=[],toRemove=[],counts={input:0,textarea:0,select:0};" +
    "function walkSnap(lb,cb){" +
    "var lk=lb.children||[],ck=cb.children||[];" +
    "for(var idx=0;idx<lk.length&&idx<ck.length;idx++){" +
    "var le=lk[idx],ce=ck[idx],nm=le.nodeName;" +
    "var isHelper=le.hasAttribute('data-papyrus-editor-helper')||(le.classList&&(le.classList.contains('papyrus-comment-pin')||le.classList.contains('papyrus-comment-badge')||le.classList.contains('papyrus-comment-popover')));" +
    "var cs=typeof getComputedStyle==='function'?getComputedStyle(le):null;" +
    "var hid=Boolean(le.hidden||le.hasAttribute('hidden')||le.hasAttribute('data-papyrus-hidden')||le.getAttribute('aria-hidden')==='true'||(cs&&(cs.display==='none'||cs.visibility==='hidden')));" +
    "if(nm==='SCRIPT'||nm==='STYLE'||nm==='NOSCRIPT'||isHelper||hid){toRemove.push(ce);continue;}" +
    "if(nm==='INPUT'){" +
    "var tp=String(le.type||'text').toLowerCase();" +
    "if(tp==='hidden'){toRemove.push(ce);continue;}" +
    "if(tp!=='password'){" +
    "var cIdx=counts.input++;" +
    "if(tp==='checkbox'||tp==='radio'){if(le.checked)ce.setAttribute('checked','');else ce.removeAttribute('checked');controls.push({tag:'input',idx:cIdx,id:le.id||'',name:le.getAttribute('name')||'',type:tp,checked:Boolean(le.checked)});}" +
    "else{ce.setAttribute('value',le.value||'');controls.push({tag:'input',idx:cIdx,id:le.id||'',name:le.getAttribute('name')||'',type:tp,value:String(le.value||'')});}" +
    "}" +
    "}else if(nm==='TEXTAREA'){" +
    "var tIdx=counts.textarea++;ce.textContent=le.value||'';controls.push({tag:'textarea',idx:tIdx,id:le.id||'',name:le.getAttribute('name')||'',value:String(le.value||'')});" +
    "}else if(nm==='SELECT'){" +
    "var sIdx=counts.select++,opts=ce.options||[],si=typeof le.selectedIndex==='number'?le.selectedIndex:-1;" +
    "for(var oi=0;oi<opts.length;oi++){if(oi===si)opts[oi].setAttribute('selected','');else opts[oi].removeAttribute('selected');}" +
    "controls.push({tag:'select',idx:sIdx,id:le.id||'',name:le.getAttribute('name')||'',selectedIndex:si});" +
    "}" +
    "walkSnap(le,ce);}}" +
    "if(clone){walkSnap(document.body,clone);for(var r=0;r<toRemove.length;r++){if(toRemove[r].parentNode)toRemove[r].parentNode.removeChild(toRemove[r]);}}" +
    "parent.postMessage({type:'papyrus-snapshot-result',requestId:e.data.requestId,html:clone?clone.innerHTML:'',controls:controls},'*');return;}" +
    "if(e.data.type==='papyrus-chat-result'){var waiting=chatPending[e.data.seq];if(!waiting)return;delete chatPending[e.data.seq];" +
    "if(e.data.sent===true)waiting.resolve();else waiting.reject(chatError(e.data.reason||'not-sent'));return;}" +
    "if(e.data.type!=='papyrus-state-result')return;" +
    // One write answers every call coalesced into it, so no superseded promise
    // is left pending (DET-PAP-160).
    "var ids=e.data.seqs||[];" +
    "for(var i=0;i<ids.length;i++){var r=pending[ids[i]];if(r){delete pending[ids[i]];r(e.data.result||{saved:false,reason:'refused'});}}" +
    "});" +
    "window.papyrus=window.papyrus||{};window.papyrus.state={get:get,set:set,delete:del};" +
    "window.papyrus.chat={send:send};" +
    "})();";

  /** The helper with this document's saved state embedded. */
  function themedStateHelper(effectiveState) {
    // DET-PAP-380: a received document shows its signed state with the
    // reader's entries applied, as the server computed it.
    if (effectiveState && typeof effectiveState === 'object' && !Array.isArray(effectiveState)) {
      return STATE_HELPER.replace('__STATE__', () => JSON.stringify(effectiveState).replace(/</g, '\\u003c'));
    }
    const raw = documentStateText(currentBody).trim();
    let literal = '{}';
    if (raw) {
      // Validate before embedding: a document must not be broken by its own
      // bad state, and an unparseable value must not break the helper either.
      try {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) literal = JSON.stringify(parsed).replace(/</g, '\\u003c');
      } catch (err) {
        console.warn('[papyrus] document state is not valid JSON; starting empty', err);
      }
    }
    return STATE_HELPER.replace('__STATE__', () => literal);
  }

  function readOnlyStateHelper(rawStateText) {
    const raw = String(rawStateText || '').trim();
    let literal = '{}';
    if (raw) {
      try {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
          literal = JSON.stringify(parsed).replace(/</g, '\\u003c');
        }
      } catch (_) {}
    }
    return '(function(){' +
      'var value=' + literal + ';' +
      'if(!value||typeof value!=="object"||Array.isArray(value))value={};' +
      'var root=document.documentElement;' +
      'function ready(){root.removeAttribute("data-papyrus-state-booting");}' +
      'if(document.readyState==="loading"){root.setAttribute("data-papyrus-state-booting","");document.addEventListener("DOMContentLoaded",ready,{once:true});}' +
      'function copy(v){try{return JSON.parse(JSON.stringify(v));}catch(e){return {};}}' +
      'function get(){return copy(value);}' +
      'function pathOf(v){var p=typeof v==="string"?[v]:(Array.isArray(v)?v.slice():null);if(!p||!p.length)return null;for(var i=0;i<p.length;i++)if(typeof p[i]!=="string"||!p[i])return null;return p;}' +
      'function set(candidate,next){var p=pathOf(candidate);if(!p)return Promise.resolve({saved:false,reason:"invalid-path"});var t=value;for(var i=0;i<p.length-1;i++){if(!t[p[i]]||typeof t[p[i]]!=="object")t[p[i]]={};t=t[p[i]];}try{t[p[p.length-1]]=JSON.parse(JSON.stringify(next));}catch(_){}return Promise.resolve({saved:false,reason:"read-only"});}' +
      'function del(candidate){var p=pathOf(candidate);if(!p)return Promise.resolve({saved:false,reason:"invalid-path"});var t=value;for(var i=0;i<p.length-1;i++){if(!t[p[i]]||typeof t[p[i]]!=="object")return Promise.resolve({saved:false,reason:"read-only"});t=t[p[i]];}delete t[p[p.length-1]];return Promise.resolve({saved:false,reason:"read-only"});}' +
      'window.papyrus=window.papyrus||{};window.papyrus.state={get:get,set:set,delete:del};' +
      'window.papyrus.chat={send:function(){return Promise.reject(new Error("read-only"));}};' +
      '})();';
  }

  let liveSnapshotSeq = 0;
  const liveSnapshotWaiters = new Map();
  function requestLiveCanvasSnapshot(timeoutMs = 400) {
    if (!canvasEl || canvasEl.hidden || !canvasEl.contentWindow || (canvasEl.dataset && canvasEl.dataset.versionView)) {
      return Promise.resolve(null);
    }
    const requestId = 'snap-' + (++liveSnapshotSeq);
    return new Promise(resolve => {
      const timer = setTimeout(() => {
        liveSnapshotWaiters.delete(requestId);
        resolve(null);
      }, timeoutMs);
      liveSnapshotWaiters.set(requestId, payload => {
        clearTimeout(timer);
        liveSnapshotWaiters.delete(requestId);
        resolve(payload || null);
      });
      try {
        canvasEl.contentWindow.postMessage({ type: 'papyrus-snapshot-request', requestId }, '*');
      } catch (_) {
        clearTimeout(timer);
        liveSnapshotWaiters.delete(requestId);
        resolve(null);
      }
    });
  }

  // documentId -> { timer, seqs, operations }. One entry per document, so a
  // burst becomes one guarded request without ever widening into root state.
  const pendingStateWrites = new Map();
  // documentId -> Promise<{saved, reason?}> for the guarded request currently
  // in flight. Outward actions drain both maps before they snapshot content.
  const activeStateWrites = new Map();
  // REQ-PAP-382 / DET-PAP-380: documentId -> {state, entries} for a received
  // document — its signed state with the reader's entries applied.
  const readerEntryViews = new Map();

  function replyStateResult(seqs, result) {
    const target = canvasEl.contentWindow;
    if (!target || !seqs.length) return;
    target.postMessage({ type: 'papyrus-state-result', seqs, result }, '*');
  }

  function queueStateWrite(documentId, operation, seq) {
    let entry = pendingStateWrites.get(documentId);
    if (!entry) {
      // DET-PAP-380: a received document's writes are the reader's entries.
      entry = { timer: null, seqs: [], operations: [], received: !!(current && current.id === documentId && current.immutable) };
      pendingStateWrites.set(documentId, entry);
    }
    entry.operations.push(operation);
    if (typeof seq === 'number') entry.seqs.push(seq);
    if (entry.timer) clearTimeout(entry.timer);
    entry.timer = setTimeout(() => { flushStateWrite(documentId); }, STATE_DEBOUNCE_MS);
  }

  async function flushStateWrite(documentId) {
    const active = activeStateWrites.get(documentId);
    if (active) {
      const result = await active;
      if (!result.saved) return result;
      return pendingStateWrites.has(documentId)
        ? flushStateWrite(documentId)
        : result;
    }
    const entry = pendingStateWrites.get(documentId);
    if (!entry) return { saved: true };
    pendingStateWrites.delete(documentId);
    if (entry.timer) clearTimeout(entry.timer);
    const seqs = entry.seqs.slice();
    if (entry.received) {
      const request = writeReaderEntries(documentId, entry.operations, seqs);
      activeStateWrites.set(documentId, request);
      try {
        return await request;
      } finally {
        if (activeStateWrites.get(documentId) === request) activeStateWrites.delete(documentId);
      }
    }
    // Issue #1083: the version this page's own write starts from.
    let ownBase = typeof versionTokens === 'undefined' ? null : versionTokens.get(documentId);
    const request = (async () => {
      let result;
      try {
        let sendAttempts = 0;
        const postState = () => {
          sendAttempts += 1;
          ownBase = typeof versionTokens === 'undefined' ? null : versionTokens.get(documentId);
          return api('/documents/' + documentId + '/state', {
            method: 'POST',
            ifMatch: true,
            body: JSON.stringify({ operations: entry.operations }),
          });
        };
        const response = await (typeof entryFollow !== 'undefined' && entryFollow
          ? entryFollow.writeWithRetry(documentId, postState)
          : postState());
        if (!response || !response.meta || !response.state || typeof response.state !== 'object'
            || Array.isArray(response.state)) {
          throw new Error('the state write returned no authoritative document state');
        }
        // DET-PAP-160 / issue #1083: the frame already shows this state, so an
        // open inline editor that held the starting version moves with it.
        if (typeof inlineSession !== 'undefined' && inlineSession && ownBase !== null
          && inlineSession.documentId === documentId && inlineSession.version === ownBase) {
          inlineSession.version = versionTokens.get(documentId);
        }
        // Keep the held body and metadata in step without repainting: the
        // reader may still be typing into the frame this state came from.
        if (current && current.id === documentId) {
          currentBody = withDocumentState(currentBody, JSON.stringify(response.state));
          lastRenderedCanvasKey = null;
          current = { ...current, ...response.meta };
          markDocumentModified(currentBody);
          if (typeof refreshClearValuesAction === 'function') refreshClearValuesAction();
          if (sendAttempts > 1) renderCanvas(false);
          await Promise.all([
            refreshDocumentHistory({ preserveCanvas: true }).catch(() => {}),
            refreshList().catch(() => {}),
          ]);
        }
        result = { saved: true };
      } catch (err) {
        // REQ-PAP-175: every refusal reaches the calling script with a reason.
        // Never {saved:true} while nothing was stored.
        result = { saved: false, reason: (err && err.message) ? err.message : 'refused' };
      }
      if (current && current.id === documentId) replyStateResult(seqs, result);
      return result;
    })();
    activeStateWrites.set(documentId, request);
    try {
      return await request;
    } finally {
      if (activeStateWrites.get(documentId) === request) activeStateWrites.delete(documentId);
    }
  }

  // REQ-PAP-382 / DET-PAP-380 (issue #1515): the recipient's text for one
  // open text block, after any pending state writes of the document settle.
  // One request per message, in arrival order.
  let recipientTextQueue = Promise.resolve();
  function writeRecipientText(documentId, anchor, text) {
    recipientTextQueue = recipientTextQueue.then(async () => {
      await flushStateWrite(documentId).catch(() => {});
      try {
        const response = await api('/documents/' + documentId + '/reader-entries', {
          method: 'POST',
          body: JSON.stringify({ text: { [anchor]: text } }),
        });
        if (response && response.saved === true) {
          const responseText = response.text && typeof response.text === 'object' ? response.text : {};
          const held = readerEntryViews.get(documentId);
          const state = response.state && typeof response.state === 'object' ? response.state : held && held.state;
          readerEntryViews.set(documentId, { state, text: responseText, entries: Object.keys(responseText).length > 0 || !!(held && held.entries) });
          lastRenderedCanvasKey = null;
          if (current && current.id === documentId && typeof refreshClearValuesAction === 'function') refreshClearValuesAction();
          if (current && current.id === documentId && typeof refreshReceivedVersionBadge === 'function') refreshReceivedVersionBadge();
        } else if (current && current.id === documentId) {
          status((response && typeof response.reason === 'string' && response.reason) || t('recipientText.failed'), true);
        }
      } catch (err) {
        if (current && current.id === documentId) status((err && err.message) || t('recipientText.failed'), true);
      }
    });
    return recipientTextQueue;
  }

  // REQ-PAP-382 / DET-PAP-380: every write of a received document is
  // answered, and none of them is a document version.
  async function writeReaderEntries(documentId, operations, seqs) {
    let result;
    try {
      const response = await api('/documents/' + documentId + '/reader-entries', {
        method: 'POST',
        body: JSON.stringify({ operations }),
      });
      if (response && response.saved === true && response.state && typeof response.state === 'object') {
        const held = readerEntryViews.get(documentId);
        readerEntryViews.set(documentId, { state: response.state, text: (response.text && typeof response.text === 'object') ? response.text : (held && held.text) || {}, entries: true });
        lastRenderedCanvasKey = null;
        if (current && current.id === documentId && typeof refreshClearValuesAction === 'function') refreshClearValuesAction();
        if (current && current.id === documentId && typeof refreshReceivedVersionBadge === 'function') refreshReceivedVersionBadge();
        result = { saved: true };
      } else {
        result = { saved: false, reason: (response && typeof response.reason === 'string' && response.reason) || 'not saved' };
      }
    } catch (_) {
      result = { saved: false, reason: 'not saved' };
    }
    if (current && current.id === documentId) replyStateResult(seqs, result);
    return result;
  }

  async function settleStateWrites(documentId) {
    if (typeof settleInlineEdits === 'function' && !await settleInlineEdits()) throw new Error(t('inlineEditor.error'));
    while (pendingStateWrites.has(documentId) || activeStateWrites.has(documentId)) {
      const result = pendingStateWrites.has(documentId)
        ? await flushStateWrite(documentId)
        : await activeStateWrites.get(documentId);
      if (!result || !result.saved) {
        throw new Error((result && result.reason) || 'the document state could not be saved');
      }
    }
  }

  // REQ-PAP-432 / DET-PAP-445 (issue #1739): keep the open editor aligned with
  // companion entries saved elsewhere without losing pending local work.
  const entryFollow = typeof PapyrusEntryFollow === 'undefined' ? null : PapyrusEntryFollow.create({
    fetchToken: documentId => api('/documents/' + documentId + '/entry-token'),
    async flushLocalWrites(documentId) {
      while (pendingStateWrites.has(documentId) || activeStateWrites.has(documentId)) {
        if (pendingStateWrites.has(documentId)) await flushStateWrite(documentId).catch(() => {});
        else await activeStateWrites.get(documentId)?.catch(() => {});
      }
    },
    isBusy(documentId) {
      if (selectedTurnActive() || (typeof helpersWorking !== 'undefined' && helpersWorking)) return true;
      return !!(inlineSession && inlineSession.documentId === documentId && (inlineSession.dirty || inlineSession.pending));
    },
    async waitUntilIdle(documentId) {
      const beforeGen = canvasRenderGeneration;
      if (inlineSession && inlineSession.documentId === documentId && (inlineSession.dirty || inlineSession.pending) && typeof settleInlineEdits === 'function') {
        await settleInlineEdits().catch(() => {});
      }
      while (current && current.id === documentId && (selectedTurnActive() || (typeof helpersWorking !== 'undefined' && helpersWorking) || (inlineSession && inlineSession.documentId === documentId && (inlineSession.dirty || inlineSession.pending)))) {
        await new Promise(resolve => { entryFollowIdleWaiters.add(resolve); });
      }
      return { rerendered: canvasRenderGeneration !== beforeGen };
    },
    currentDocument: () => current,
    async reloadMutable(documentId) {
      const doc = await api('/documents/' + documentId);
      if (!current || current.id !== documentId) return;
      current = doc;
      currentBody = doc.body_html;
      markDocumentModified(currentBody);
      updateHeader({ title: doc.title, designSelect: { value: doc.design } });
      await Promise.all([
        refreshDocumentHistory({ preserveCanvas: true }).catch(() => {}),
        refreshDocumentVersion().catch(() => {}),
        refreshList().catch(() => {}),
      ]);
    },
    async reloadReceived(documentId) {
      await loadReaderEntries(documentId);
      if (current && current.id === documentId && typeof refreshClearValuesAction === 'function') refreshClearValuesAction();
      if (current && current.id === documentId && typeof refreshReceivedVersionBadge === 'function') refreshReceivedVersionBadge();
    },
    renderPreservingView() {
      if (!current) return;
      if (current.immutable && !activeReceivedReview) renderReceivedCanvas(current.source_html);
      else { renderCanvas(false); refreshSelfStyled(); }
    },
    isStaleError: err => Boolean(err && err.name === 'StaleDocumentError'),
  });
  function pollEntryFollow(documentId = current && current.id) {
    if (!entryFollow || !documentId || !current || current.id !== documentId) return Promise.resolve(null);
    return entryFollow.poll(documentId);
  }
  function resetEntryFollow(documentId) {
    entryFollow?.reset(documentId);
  }

  /**
   * Write the sandbox for the render about to happen.
   *
   * Every path that assigns `canvasEl.srcdoc` calls this first, because sandbox
   * flags are read at navigation time and the attribute otherwise carries over
   * from whatever was rendered before — so a received document opened straight
   * after one of the author's own would have inherited the escape token. That
   * is the fail-open case, and it is why this is one function rather than a
   * line repeated at three call sites.
   */
  function applyCanvasSandbox(received, targetFrame = canvasEl) {
    targetFrame.setAttribute('sandbox', canvasSandbox(received));
  }

  let stagingCanvasState = null;
  let lastRenderedCanvasKey = null;
  function discardStagingCanvas() {
    if (!stagingCanvasState) return;
    clearTimeout(stagingCanvasState.timer);
    stagingCanvasState.frame.onload = null;
    stagingCanvasState.frame.remove();
    stagingCanvasState = null;
  }
  function invalidateCanvasRenderCache() {
    discardStagingCanvas();
    lastRenderedCanvasKey = null;
  }
  function commitStagingCanvas(documentId = null) {
    const staging = stagingCanvasState;
    if (!staging) return;
    if (documentId && staging.documentId !== documentId) return;
    if (!current || current.id !== staging.documentId) {
      discardStagingCanvas();
      return;
    }
    clearTimeout(staging.timer);
    stagingCanvasState = null;
    const nextFrame = staging.frame;
    const oldFrame = canvasEl;
    oldFrame.onload = null;
    oldFrame.removeAttribute('id');
    nextFrame.id = 'canvas';
    nextFrame.className = 'document-viewport__canvas';
    nextFrame.removeAttribute('aria-hidden');
    nextFrame.hidden = false;
    canvasEl = nextFrame;
    noticeEl.hidden = true;
    stampCanvas();
    oldFrame.remove();
    staging.onPromoted?.();
  }
  function prepareStageSwap(renderKey, allowStage) {
    const stageContainer = el('canvas-stage');
    const docId = current ? current.id : '';
    if (renderKey && lastRenderedCanvasKey === renderKey && !stagingCanvasState && canvasEl.dataset.documentId === docId && !canvasEl.hidden && !canvasEl.dataset.versionView) {
      return { skip: true, stage: null };
    }
    const canStage = Boolean(
      allowStage && stageContainer && docId && !canvasEl.hidden && canvasEl.dataset.documentId === docId && canvasEl.srcdoc
    );
    discardStagingCanvas();
    lastRenderedCanvasKey = renderKey;
    if (!canStage) return { skip: false, stage: null };
    const nextFrame = document.createElement('iframe');
    nextFrame.className = 'document-viewport__canvas document-viewport__canvas--staging';
    nextFrame.setAttribute('aria-hidden', 'true');
    stageContainer.appendChild(nextFrame);
    return { skip: false, stage: { container: stageContainer, frame: nextFrame, docId } };
  }

  /** Whether what the canvas is showing came from someone else. */
  function isReceivedDocument() {
    return !!(current && current.immutable) || !!activeReceivedReview;
  }

  /** Render or hide the top-of-canvas Signal banner for waiting / returned fill-in copies. */
  function renderDropStatusBanner() {
    const elBanner = document.getElementById('drop-status-banner');
    if (!elBanner) return;
    if (!current || activeReceivedReview) {
      elBanner.hidden = true;
      elBanner.replaceChildren();
      return;
    }
    const Signal = window.PapyrusSignal;
    if (!Signal) {
      elBanner.hidden = true;
      elBanner.replaceChildren();
      return;
    }
    if (current.waiting_drop) {
      const wait = current.waiting_drop;
      const recipient = wait.recipient_label || '';
      const revokeBtn = Signal.button({
        document,
        variant: 'secondary',
        text: t('drop.revokeLink'),
        attributes: { 'data-drop-banner-action': 'revoke', 'data-drop-id': wait.drop_id },
        onClick: async () => {
          revokeBtn.disabled = true;
          try {
            await api('/drops/' + encodeURIComponent(wait.drop_id) + '/revoke', { method: 'POST', body: '{}' });
            await openDoc(current.id);
            await refreshList().catch(() => {});
            status(t('drop.revoked'));
          } catch (err) {
            revokeBtn.disabled = false;
            status(err?.message || t('drop.revokeFailed'), true);
          }
        },
      });
      elBanner.replaceChildren(Signal.banner({
        document,
        info: true,
        title: t('drop.waitingBannerTitle', { recipient }),
        detail: t('drop.waitingBannerDetail'),
        attributes: { 'data-drop-waiting-banner': wait.drop_id },
        trailing: Signal.actionGroup({ document, actions: [revokeBtn] }),
      }));
      elBanner.hidden = false;
      return;
    }
    if (current.returned_drop && !current.returned_drop.dismissed) {
      const ret = current.returned_drop;
      const recipient = ret.recipient_label || '';
      const detailParts = [t('drop.returnedBannerDetail', { count: ret.entries_count || 0 })];
      if (ret.note && ret.note.trim()) {
        detailParts.push(t('drop.noteSummary', { note: ret.note.trim() }));
      }
      const dismissBtn = Signal.button({
        document,
        variant: 'quiet',
        text: t('drop.dismissNotification'),
        attributes: { 'data-drop-banner-action': 'dismiss' },
        onClick: async () => {
          dismissBtn.disabled = true;
          try {
            const updated = await api('/documents/' + encodeURIComponent(current.id) + '/drop-return/dismiss', {
              method: 'POST',
              body: '{}',
            });
            current = { ...current, returned_drop: updated.returned_drop };
            renderDropStatusBanner();
          } catch (err) {
            dismissBtn.disabled = false;
            status(err?.message || t('drop.dismissFailed'), true);
          }
        },
      });
      elBanner.replaceChildren(Signal.banner({
        document,
        info: true,
        title: t('drop.returnedBannerTitle', { recipient }),
        detail: detailParts.join(' · '),
        attributes: { 'data-drop-returned-banner': ret.drop_id },
        trailing: Signal.actionGroup({ document, actions: [dismissBtn] }),
      }));
      elBanner.hidden = false;
      return;
    }
    elBanner.hidden = true;
    elBanner.replaceChildren();
  }

  // REQ-PAP-361 / DET-PAP-354: the parent owns source, versions and navigation.
  // A reused iframe WindowProxy alone cannot identify an outgoing document.
  let inlineRender = 0;
  let inlineSession = null;
  const inlineFlushes = new Map();
  let parallelPassageOffers = null;
  function parallelPassageBinding() {
    return { identityId: activeFingerprint, documentId: current?.id, renderId: inlineSession?.renderId,
      presentation: documentPresentation,
      version: current ? versionTokens.get(current.id) : null, mutable: !!current && !isReceivedDocument() && !current.waiting_drop,
      idle: !streaming && !documentPresentationPending };
  }
  function offerParallelPassages(event) {
    if (typeof PapyrusParallelPassages === 'undefined') return;
    if (!parallelPassageOffers) parallelPassageOffers = PapyrusParallelPassages.createController({
      snapshot: parallelPassageBinding, settle: settleInlineEdits,
      request: binding => api('/documents/' + binding.documentId + '/parallel-passages?anchor_id=' + encodeURIComponent(binding.anchor), { ifMatchToken: binding.version }),
      hasModal: () => !!document.querySelector('dialog[open]'),
      waitForModal: () => new Promise(resolve => {
        const modal = document.querySelector('dialog[open]');
        if (!modal) resolve(); else modal.addEventListener('close', resolve, { once: true });
      }),
      setEnabled: postInlineEnabled,
      confirm: message => appConfirm(message, t('parallelPassages.confirm'), t('parallelPassages.keep'), 'primary', false, t('parallelPassages.title')),
      send: (message, options) => sendChat(message, null, null, message, null, null, null, options),
      installRetry: (binding, run) => installParallelTranslationRetry(binding, run),
      notice: reason => status(t('parallelPassages.' + reason), true), t,
      languageName: language => {
        try { return new Intl.DisplayNames([localeStore.get()], { type: 'language' }).of(language) || language; }
        catch (_) { return language; }
      },
    });
    void parallelPassageOffers.consider(event);
  }
  // Issue #1146: the inline editing toolbar follows the app's colour scheme.
  // The app's resolved design tokens go to the toolbar only, never to the
  // authored document; the toolbar surface re-derives its own roles.
  const INLINE_TOOLBAR_ROLES = new Set(['--surface-workspace', '--surface-panel', '--surface-raised', '--surface-hover', '--surface-recessed',
    '--content-primary', '--content-secondary', '--content-muted', '--edge-quiet', '--edge-structural', '--border-primary']);
  function inlineChrome() {
    const tokens = {};
    if (typeof getComputedStyle !== 'function' || !document.body) return tokens;
    const style = getComputedStyle(document.body);
    for (let index = 0; index < style.length; index += 1) {
      const name = style[index];
      if (name.startsWith('--') && !INLINE_TOOLBAR_ROLES.has(name)) tokens[name] = style.getPropertyValue(name).trim();
    }
    return tokens;
  }
  function postInlineChrome() {
    if (!inlineSession) return;
    canvasEl.contentWindow?.postMessage({ type: 'papyrus-inline-chrome', documentId: inlineSession.documentId, renderId: inlineSession.renderId, chrome: inlineChrome() }, '*');
  }
  if (typeof MutationObserver === 'function') new MutationObserver(postInlineChrome).observe(document.documentElement, { attributes: true, attributeFilter: ['data-mode', 'data-library-palette', 'data-theme'] });
  if (typeof matchMedia === 'function') matchMedia('(prefers-color-scheme: dark)').addEventListener?.('change', postInlineChrome);
  function currentInheritedLockAnchors() {
    if (!current || current.immutable || !Array.isArray(current.inherited_locks)) return [];
    return current.inherited_locks.map(lock => lock && lock.anchor).filter(Boolean);
  }
  function prepareInlineEditor(streamingFlag) {
    for (const resolve of inlineFlushes.values()) resolve(false);
    inlineFlushes.clear();
    inlineSession = null;
    if (streamingFlag || !current || isReceivedDocument() || current.waiting_drop || typeof PapyrusInlineAssets === 'undefined') return null;
    const renderId = String(++inlineRender);
    inlineSession = { documentId: current.id, renderId, version: versionTokens.get(current.id), ready: false, dirty: false, pending: false, lastSeq: 0 };
    const labels = {};
    for (const key of ['toolbar','bold','strike','addParagraph','deleteParagraph','addBullet','deleteBullet','addRow','deleteRow','addCheck','deleteCheck','undo','redo','save','retry','saving','saved','unsaved','error','newParagraph','newBullet','newCheck','newItem','selectText','hiddenText','openLink','expandSection','collapseSection','cancel']) labels[key] = t('inlineEditor.' + key);
    return PapyrusInlineAssets.inject(PapyrusInlineAssets.assets, { documentId: current.id, renderId, labels, chrome: inlineChrome(), inheritedLocks: currentInheritedLockAnchors() });
  }
  function inlineOwnerBound(data) {
    return inlineSession && current && !current.immutable && !current.waiting_drop && !activeReceivedReview
      && current.id === inlineSession.documentId && data.documentId === inlineSession.documentId
      && data.renderId === inlineSession.renderId;
  }
  function inlineBound(data) { return inlineOwnerBound(data) && !selectedTurnActive(); }
  function postInlineEnabled(enabled) {
    if (!inlineSession) return;
    canvasEl.contentWindow?.postMessage({ type: 'papyrus-inline-enabled', documentId: inlineSession.documentId, renderId: inlineSession.renderId, enabled: !!enabled && !selectedTurnActive() && !isReceivedDocument() && !(current && current.waiting_drop) && inlineEditingEnabledFor(inlineSession.documentId) && !(typeof readerViewActive === 'function' && readerViewActive()) }, '*');
  }
  async function settleInlineEdits() {
    const session = inlineSession;
    if (!session?.ready || !current || session.documentId !== current.id) return true;
    const owner = activeConversationBinding();
    // REQ-PAP-361 / DET-PAP-354: an unavailable frame cannot acknowledge a
    // flush. Only explicitly clean work may proceed to honest inspection.
    if (canvasEl?.isConnected === false || !canvasEl?.contentWindow) {
      const clean = session.dirty === false && session.pending === false && inlineFlushes.size === 0;
      if (!clean && inlineSession === session && owner.ownsView()) status(t('inlineEditor.error'), true);
      return clean;
    }
    const requestId = String(++inlineRender);
    const saved = await new Promise(resolve => {
      const timer = setTimeout(() => { inlineFlushes.delete(requestId); resolve(false); }, 15000);
      inlineFlushes.set(requestId, result => { clearTimeout(timer); resolve(result); });
      canvasEl.contentWindow?.postMessage({ type: 'papyrus-inline-flush', documentId: session.documentId, renderId: session.renderId, requestId }, '*');
    });
    if (!saved && inlineSession === session && owner.ownsView()) status(t('inlineEditor.error'), true);
    return saved;
  }
  async function acceptInlineEdit(data) {
    if (!inlineBound(data) || inlineSession.pending || !Number.isInteger(data.seq) || data.seq <= 0
        || typeof data.anchor_id !== 'string' || !/^[0-9a-f]{16}$/.test(data.anchor_id) || !['replace', 'after', 'delete'].includes(data.operation)
        || (data.operation === 'delete' ? Object.prototype.hasOwnProperty.call(data, 'html') : typeof data.html !== 'string' || !data.html.trim())) return;
    const session = inlineSession;
    const beforeBody = currentBody;
    const sourceIdentity = typeof activeFingerprint === 'undefined' ? null : activeFingerprint;
    const sourcePresentation = typeof documentPresentation === 'undefined' ? null : documentPresentation;
    const target = canvasEl.contentWindow;
    const reply = (saved, error) => target?.postMessage({ type: 'papyrus-inline-result', documentId: session.documentId, renderId: session.renderId, seq: data.seq, saved, error }, '*');
    if (versionTokens.get(session.documentId) !== session.version) { reply(false, t('statusmsg.changedElsewhere')); return; }
    if (data.seq <= session.lastSeq) { reply(false, t('inlineEditor.error')); return; }
    session.lastSeq = data.seq;
    session.pending = true;
    try {
      // Never acquire a fresher version to replay a stale draft automatically.
      const saved = await api('/documents/' + session.documentId + '/inline-edits', {
        method: 'POST', ifMatchToken: session.version || '',
        body: JSON.stringify({ anchor_id: data.anchor_id, operation: data.operation, ...(data.operation !== 'delete' ? { html: data.html } : {}) }),
      });
      if (!saved || saved.id !== session.documentId || typeof saved.body_html !== 'string') throw new Error(t('inlineEditor.error'));
      session.version = versionTokens.get(session.documentId);
      if (inlineSession !== session || !current || current.id !== session.documentId) return;
      current = saved;
      currentBody = saved.body_html;
      markDocumentModified(currentBody);
      session.pending = false;
      reply(true);
      if (typeof notifyEntryFollowIdle === 'function') notifyEntryFollowIdle();
      // A replacement leaves the live caret and newer typing intact. Structure
      // receives fresh durable anchors from the authoritative stored document.
      if (data.operation !== 'replace') {
        for (const resolve of inlineFlushes.values()) resolve(true);
        inlineFlushes.clear();
        renderCanvas(false);
      } else {
        lastRenderedCanvasKey = null;
        const source = document.createElement('template'); source.innerHTML = currentBody;
        target?.postMessage({ type: 'papyrus-inline-addresses', entries: PapyrusInlineAssets.imageAddresses(Array.from(source.content.querySelectorAll('*'))) }, '*');
        // REQ-PAP-362 / DET-PAP-355: saving the source has already succeeded.
        // Conversation writes never enter this inline-only acknowledgement.
        offerParallelPassages({ origin: 'inline', operation: data.operation, changed: beforeBody !== currentBody,
          identityId: sourceIdentity, documentId: session.documentId, renderId: session.renderId,
          presentation: sourcePresentation,
          version: session.version, anchor: data.anchor_id });
      }
      await refreshDocumentHistory({ preserveCanvas: true }).catch(() => {});
      await refreshDocumentVersion().catch(() => {});
      await refreshList().catch(() => {});
    } catch (error) {
      session.pending = false;
      if (inlineSession === session && current?.id === session.documentId) { reply(false, error.message); status(error.message, true); }
    }
  }

  // REQ-PAP-388 / REQ-PAP-389 / DET-PAP-385 (issue #1485): web fonts a
  // document links to. Each render uses only the fonts already held (as data:
  // addresses), so the content policy keeps refusing the internet; afterwards
  // Papyrus asks about undecided sources, or fetches permitted fonts through
  // its own route and renders the still-shown document once more.
  const webFonts = (() => {
    const held = new Map(), failed = new Set(), pending = new Set(), declined = new Set();
    let latest = null, bannerSources = [], bannerEl = null;
    // Looked up on first use, so loading the runtime touches no element.
    function banner() {
      if (bannerEl) return bannerEl;
      bannerEl = document.getElementById('web-font-consent');
      if (bannerEl) bannerEl.addEventListener('click', decide);
      return bannerEl;
    }
    function preference() { return PapyrusWebFonts.parsePreference(preferences.get(PapyrusWebFonts.PREFERENCE_KEY)); }
    function permittedFonts() {
      const allowed = preference();
      return new Map([...held].filter(([url]) => { try { return PapyrusWebFonts.permitted(allowed, new URL(url).hostname.toLowerCase()); } catch (_) { return false; } }));
    }
    function showBanner(sources) {
      bannerSources = sources;
      const bannerEl = banner();
      if (!bannerEl) return;
      if (!sources.length) { bannerEl.hidden = true; bannerEl.replaceChildren(); return; }
      const Signal = window.PapyrusSignal;
      const names = sources.join(', ');
      bannerEl.replaceChildren(Signal.banner({ info: true, title: t('webFonts.bannerTitle'), detail: t('webFonts.bannerDetail', { sources: names }),
        attributes: { 'data-web-font-sources': names },
        trailing: Signal.actionGroup({ actions: [
          Signal.button({ variant: 'quiet', text: t('webFonts.notNow'), attributes: { 'data-web-font-action': 'decline' } }),
          Signal.button({ variant: 'primary', text: t('webFonts.load'), attributes: { 'data-web-font-action': 'load' } }),
        ] }) }));
      bannerEl.hidden = false;
    }
    async function savePreference(next) {
      await preferences.save(PapyrusWebFonts.PREFERENCE_KEY, PapyrusWebFonts.serialize(next));
      failed.clear();
      if (latest) latest.render();
    }
    async function decide(event) {
      const action = event.target.closest('[data-web-font-action]')?.dataset.webFontAction;
      if (!action) return;
      const sources = bannerSources.slice();
      if (action === 'decline') { sources.forEach(source => declined.add(source)); showBanner([]); return; }
      const stored = preference();
      try { await savePreference({ always: stored.always, sources: [...new Set([...stored.sources, ...sources])] }); }
      catch (_) { status(t('webFonts.saveFailed'), true); }
    }
    return {
      html(text) { return PapyrusWebFonts.substitute(text, permittedFonts()); },
      css(text) { return PapyrusWebFonts.substitute(text, permittedFonts(), { css: true }); },
      after(html, css, render) {
        const documentId = current && current.id;
        latest = { documentId, render };
        const found = [...PapyrusWebFonts.sources(html), ...PapyrusWebFonts.sources(css, { css: true })];
        const allowed = preference();
        showBanner([...new Set(found.map(font => font.source))].filter(source => !PapyrusWebFonts.permitted(allowed, source) && !declined.has(source)));
        const wanted = found.filter(font => PapyrusWebFonts.permitted(allowed, font.source) && !held.has(font.url) && !failed.has(font.url) && !pending.has(font.url));
        if (!wanted.length) return;
        wanted.forEach(font => pending.add(font.url));
        Promise.all(wanted.map(font => api('/web-fonts/font?url=' + encodeURIComponent(font.url))
          .then(data => { held.set(font.url, 'data:' + data.media_type + ';base64,' + data.data); return true; },
            () => { failed.add(font.url); return false; })
          .finally(() => pending.delete(font.url))))
          .then(results => {
            if (results.some(Boolean) && latest && latest.documentId === documentId && current && current.id === documentId) latest.render();
          });
      },
      // Settings changed the preference: forget what it no longer permits.
      async setPreference(next) { await savePreference(next); },
      preference,
    };
  })();

  function canvasContainmentCspMeta(origin = (typeof window !== 'undefined' && window.location ? window.location.origin : '')) {
    const valid = typeof origin === 'string' && /^https?:\/\/[^;'"\s<>]+$/.test(origin) ? origin : '';
    const loopback = valid.match(/^http:\/\/(127\.0\.0\.1|localhost):(\d+)$/);
    const originSrc = loopback
      ? `http://127.0.0.1:${loopback[2]} http://localhost:${loopback[2]}`
      : valid;
    const prefix = originSrc ? `${originSrc} ` : '';
    return `<meta http-equiv="Content-Security-Policy" content="default-src ${originSrc || "'none'"}; script-src ${prefix}'unsafe-inline'; style-src ${prefix}'unsafe-inline' data:; img-src ${prefix}data: blob:; font-src ${prefix}data:; media-src ${prefix}data: blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'">`;
  }

  function findOpenHeadTag(html) {
    const matcher = /<!--[\s\S]*?-->|(<head\b[^>]*>)/gi;
    let match;
    while ((match = matcher.exec(html)) !== null) {
      if (match[1]) return { index: match.index, length: match[0].length };
    }
    return null;
  }

  function renderCanvas(streamingFlag) {
    if (typeof isVersionViewActive === 'function' && isVersionViewActive()) return;
    applyDocumentZoom();
    if (typeof syncDocumentZoomUi === 'function') syncDocumentZoomUi();
    if (typeof refreshClearValuesAction === 'function') refreshClearValuesAction();
    const designCss = document.getElementById('design-style').textContent;
    // REQ-PAP-388: the design's linked web fonts, as held data: addresses.
    const css = webFonts.css(designCss);
    const bodyHtml = webFonts.html(currentBody);
    const stateHelper = themedStateHelper();
    const helper = themedCommentHelper();
    const inlineDirty = Boolean(inlineSession && inlineSession.documentId === (current && current.id) && inlineSession.dirty);
    const inlineDesired = Boolean(!streamingFlag && current && !isReceivedDocument() && !current.waiting_drop && typeof PapyrusInlineAssets !== 'undefined');
    const modeValue = typeof effectiveMode === 'function' ? effectiveMode() : '';
    const inheritedLocks = currentInheritedLockAnchors();
    const renderKey = streamingFlag ? null : JSON.stringify([
      current ? current.id : '',
      current ? Boolean(current.immutable) : false,
      current ? Boolean(current.waiting_drop) : false,
      css,
      bodyHtml,
      stateHelper,
      inlineDesired,
      modeValue,
      inheritedLocks,
      currentReviewOverlays.map(c => c.comment_id || c.id || ''),
    ]);
    const prep = prepareStageSwap(renderKey, !streamingFlag && !inlineDirty);
    if (!prep.skip) {
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      const inline = prepareInlineEditor(streamingFlag);
      const onLoaded = () => { applyCommentMode(); postHistoryStateToCanvas(); if (inlineSession) inlineSession.ready = true; postInlineEnabled(!selectedTurnActive()); flushPendingReveal(); postReviewOverlays(); if (typeof applyReaderView === 'function') applyReaderView(); if (typeof syncCanvasFindState === 'function') syncCanvasFindState(); };
      const stageEntry = prep.stage ? { frame: prep.stage.frame, documentId: prep.stage.docId, timer: null, onPromoted: onLoaded } : null;
      if (stageEntry) stagingCanvasState = stageEntry;
      const prevCanvas = canvasEl;
      if (prep.stage) canvasEl = prep.stage.frame;
      try {
        // DD-126: the popup escape follows the document's provenance, written
        // before the `srcdoc` below starts the navigation that reads it.
        applyCanvasSandbox(isReceivedDocument());
        const inspectGeneration = ++canvasInspectGeneration;
        canvasEl.dataset.inspectGeneration = String(inspectGeneration);
        if (stageEntry) {
          stageEntry.frame.onload = () => {
            if (stagingCanvasState !== stageEntry) return;
            clearTimeout(stageEntry.timer);
            stageEntry.timer = setTimeout(() => { if (stagingCanvasState === stageEntry) commitStagingCanvas(stageEntry.documentId); }, 350);
          };
        } else if (!streamingFlag) {
          canvasEl.onload = () => { applyCommentMode(); postHistoryStateToCanvas(); if (inlineSession) inlineSession.ready = true; postInlineEnabled(!selectedTurnActive()); flushPendingReveal(); postReviewOverlays(); if (typeof applyReaderView === 'function') applyReaderView(); if (typeof syncCanvasFindState === 'function') syncCanvasFindState(); };
          stampCanvas();
        } else {
          canvasEl.onload = () => { applyCommentMode(); postHistoryStateToCanvas(); if (inlineSession) inlineSession.ready = true; postInlineEnabled(!selectedTurnActive()); postReviewOverlays(); if (typeof applyReaderView === 'function') applyReaderView(); if (typeof syncCanvasFindState === 'function') syncCanvasFindState(); };
          stampCanvas();
        }
        const canvasCspMeta = canvasContainmentCspMeta();
        const nl = s => String(s || '').split('\n').length - 1;
        const bodyLineOffset = nl(canvasCspMeta) + nl(inline ? inline.head : '') + nl(designStyleTag(css)) + nl(stateHelper);
        canvasEl.srcdoc = '<!doctype html><html><head><meta charset="utf-8">' +
          canvasCspMeta +
          // REQ-PAP-172 / DET-PAP-157: Papyrus helpers precede both the design
          // and body. A self-styled body's later unlayered CSS must win instead of
          // being silently overridden by helper links appended after its content.
          (inline ? inline.head : '<link rel="stylesheet" href="/tokens.css"><link rel="stylesheet" href="/components.css">') +
          designStyleTag(css) +
          // Only JavaScript sets the attribute, so disabled-script fallback stays
          // readable. While set, alternatives cannot participate in first layout.
          '<style data-papyrus-state-boot>html[' + STATE_BOOT_ATTRIBUTE + '] body{display:none!important}</style>' +
          '<scr' + 'ipt>' + stateHelper + '</scr' + 'ipt>' +
          '<scr' + 'ipt>' + themedCanvasViewHelper(current && current.id) + '</scr' + 'ipt>' +
          '<scr' + 'ipt>' + ZOOM_INPUT_HELPER + '</scr' + 'ipt>' +
          '<scr' + 'ipt>' + themedInspectHelper(inspectGeneration, bodyLineOffset) + '</scr' + 'ipt>' +
          '<scr' + 'ipt src="/document-find.js"></scr' + 'ipt>' +
          '<scr' + 'ipt>' + themedFindHelper() + '</scr' + 'ipt>' +
          '</head><body data-papyrus-body' + (streamingFlag ? ' data-papyrus-streaming' : '') + '>' +
          bodyHtml +
          (inline ? inline.body : '') +
          (streamingFlag || current?.immutable || current?.waiting_drop ? '' : '<scr' + 'ipt data-papyrus-editor-helper src="/image-drop.js"></scr' + 'ipt>' +
            '<scr' + 'ipt data-papyrus-editor-helper>' + themedImageDropHelper() + '</scr' + 'ipt>' +
            '<scr' + 'ipt data-papyrus-editor-helper>' + HISTORY_SHORTCUT_HELPER + '</scr' + 'ipt>') +
          (inline ? '' : '<scr' + 'ipt src="/signal-components.js"></scr' + 'ipt>') +
          // DET-PAP-382: Recipient view lives in the author's own document only.
          (current && !current.immutable ? '<scr' + 'ipt data-papyrus-editor-helper src="/reader-view.js"></scr' + 'ipt>' +
            '<scr' + 'ipt data-papyrus-editor-helper>PapyrusReaderView.install(document,' +
            JSON.stringify({ inheritedLocks }).replace(/</g, '\\u003c') +
            ');</scr' + 'ipt>' : '') +
          '<scr' + 'ipt src="/action-tooltip.js"></scr' + 'ipt>' +
          '<scr' + 'ipt src="/comment-scope.js"></scr' + 'ipt>' +
          '<scr' + 'ipt>' + helper + '</scr' + 'ipt></body></html>';
      } finally {
        canvasEl = prevCanvas;
      }
    } else if (!streamingFlag) {
      flushPendingReveal();
    }
    // REQ-PAP-388 / DET-PAP-385: ask about, or fetch, the fonts it links to.
    webFonts.after(currentBody, designCss, () => renderCanvas(streamingFlag));
  }

  function themedImageDropHelper() {
    const tok = getComputedStyle(document.documentElement);
    return IMAGE_DROP_HELPER
      .replaceAll('__ACCENT__', tok.getPropertyValue('--primary').trim() || '#4d8dff')
      .replaceAll('__ACCENT_INK__', tok.getPropertyValue('--on-primary').trim() || '#fff');
  }

  function imageDropError(code) {
    const key = {
      image_drop_multiple: 'imageDrop.errorMultiple', image_drop_unsupported: 'imageDrop.errorUnsupported',
      image_drop_empty: 'imageDrop.errorEmpty', image_drop_too_large: 'imageDrop.errorTooLarge',
      image_drop_mismatch: 'imageDrop.errorMismatch', image_drop_unreadable: 'imageDrop.errorUnreadable',
      image_drop_unsafe_svg: 'imageDrop.errorUnsafeSvg', image_drop_position: 'imageDrop.errorPosition',
    }[code];
    status(t(key || 'imageDrop.errorUnreadable'), true);
  }

  function bytesToBase64(buffer) {
    const bytes = new Uint8Array(buffer);
    let binary = '';
    for (let offset = 0; offset < bytes.length; offset += 0x8000) {
      binary += String.fromCharCode(...bytes.subarray(offset, offset + 0x8000));
    }
    return btoa(binary);
  }

  async function acceptCanvasImageDrop(data) {
    if (!current || current.immutable || !data?.descriptor) return;
    const documentId = current.id;
    const expected = versionTokens.get(documentId);
    const decision = PapyrusImageDrop.fileDecision(data.files);
    if (!decision.ok) { imageDropError(decision.code); return; }
    const file = decision.file;
    let buffer;
    try { buffer = await file.arrayBuffer(); }
    catch (_) { imageDropError('image_drop_unreadable'); return; }
    if (!current || current.id !== documentId || current.immutable
        || versionTokens.get(documentId) !== expected) {
      imageDropError('image_drop_position'); return;
    }
    try {
      const saved = await api('/documents/' + documentId + '/image-drops', {
        method: 'POST', ifMatchToken: expected,
        body: JSON.stringify({
          filename: file.name || t('imageDrop.unnamed'), media_type: file.type,
          data_base64: bytesToBase64(buffer), alt: t('imageDrop.alt', { name: file.name || t('imageDrop.unnamed') }),
          anchor_id: data.descriptor.anchor_id, position: data.descriptor.position,
        }),
      });
      if (!current || current.id !== documentId) return;
      current = saved; currentBody = saved.body_html;
      markDocumentModified(currentBody); renderCanvas(false); refreshSelfStyled();
      await refreshDocumentVersion();
      await refreshDocumentHistory();
      status(t('imageDrop.inserted', { name: file.name || t('imageDrop.unnamed') }));
    } catch (error) { status(error.message, true); }
  }

  // DET-PAP-048: received bytes stay immutable on disk. The canvas gets an
  // editor-only helper before rendering so target selection/highlights never
  // rewrite or become part of the signed artifact.
  // REQ-PAP-157 / DET-PAP-141 (issue #310): what was sent is not what has to be
  // shown. The attribution banner addresses a reader holding the file without
  // Papyrus; inside Papyrus it sits above the author's first line, in a frame
  // that otherwise carries only their words.
  //
  // Anchored deliberately: the FIRST element carrying the marker, which is
  // exactly where share::canonical_html writes it. An author's own content
  // resembling the banner further down is left alone — the reader is shown less
  // than the bytes contain, and that has to be bounded by Papyrus's own markup
  // at Papyrus's own position rather than by anything a sender can imitate.
  //
  // Display only. The stored artifact, its content hash, its proof block,
  // `POST /api/verify`, the export and the reader outside Papyrus are all
  // untouched — this function returns a new string and never mutates its input.
  function withoutAttributionBanner(html) {
    const source = String(html ?? '');
    const bodyAt = source.search(/<body[^>]*>/i);
    const marker = source.indexOf('<div data-papyrus-share-banner', bodyAt < 0 ? 0 : bodyAt);
    if (marker < 0) return source;
    const end = source.indexOf('</div>', marker);
    if (end < 0) return source;
    return source.slice(0, marker) + source.slice(end + '</div>'.length);
  }

  function renderReceivedCanvas(sourceHtml, overlayComments = []) {
    applyDocumentZoom();
    if (typeof syncDocumentZoomUi === 'function') syncDocumentZoomUi();
    // Someone else's bytes by definition, whatever the app's mode flags say
    // (DD-126): no context outside the sandbox.
    const received = sourceHtml;
    // REQ-PAP-388: the person viewing decides about web fonts, never the sender.
    sourceHtml = webFonts.html(withoutAttributionBanner(sourceHtml));
    currentReviewOverlays = overlayComments.slice();
    const helper = themedCommentHelper();
    // REQ-PAP-382 / DET-PAP-380: Papyrus's helper styles go first in the head,
    // as on the author's canvas (REQ-PAP-172), so the received document's own
    // design decides its look; appended after the body they overrode it.
    const helperStyles = '<link rel="stylesheet" href="/tokens.css">' +
      '<link rel="stylesheet" href="/components.css">';
    // REQ-PAP-382 / DET-PAP-380: the reader's document gets the editor's
    // state interface, ahead of the standalone runtime the signed bytes carry
    // (which defines one only when none exists), holding the effective state.
    const view = current && current.immutable && !activeReceivedReview ? readerEntryViews.get(current.id) : null;
    // DET-PAP-388 (issue #1515): the recipient writes in the open text blocks.
    const recipientText = view
      ? '<scr' + 'ipt src="/reader-view.js"></scr' + 'ipt>' +
        '<scr' + 'ipt>PapyrusReaderView.installRecipient(document,' +
        JSON.stringify({ text: view.text || {}, placeholder: t('recipientText.placeholder') }).replace(/</g, '\\u003c') +
        ');</scr' + 'ipt>'
      : '';
    const addition = '<scr' + 'ipt src="/signal-components.js"></scr' + 'ipt>' +
      '<scr' + 'ipt src="/action-tooltip.js"></scr' + 'ipt>' +
      '<scr' + 'ipt src="/comment-scope.js"></scr' + 'ipt>' +
      '<scr' + 'ipt>' + helper + '</scr' + 'ipt>' + recipientText;
    const canvasCspMeta = canvasContainmentCspMeta();
    let headStart = canvasCspMeta +
      helperStyles +
      '<scr' + 'ipt>' + themedCanvasViewHelper(current && current.id) + '</scr' + 'ipt>' +
      '<scr' + 'ipt>' + ZOOM_INPUT_HELPER + '</scr' + 'ipt>' +
      '<scr' + 'ipt src="/document-find.js"></scr' + 'ipt>' +
      '<scr' + 'ipt>' + themedFindHelper() + '</scr' + 'ipt>';
    if (view && view.state) {
      headStart += '<style data-papyrus-state-boot>html[' + STATE_BOOT_ATTRIBUTE + '] body{display:none!important}</style>' +
        '<scr' + 'ipt>' + themedStateHelper(view.state) + '</scr' + 'ipt>';
    }
    const head = findOpenHeadTag(sourceHtml);
    sourceHtml = head
      ? sourceHtml.slice(0, head.index + head.length) + headStart + sourceHtml.slice(head.index + head.length)
      : headStart + sourceHtml;
    const lower = sourceHtml.toLowerCase();
    const closing = lower.lastIndexOf('</body>');
    const modeValue = typeof effectiveMode === 'function' ? effectiveMode() : '';
    const renderKey = JSON.stringify([
      current ? current.id : '',
      true,
      sourceHtml,
      view ? view.state : null,
      view ? view.text : null,
      modeValue,
      overlayComments.map(c => c.comment_id || c.id || ''),
    ]);
    const prep = prepareStageSwap(renderKey, true);
    if (!prep.skip) {
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      const onLoaded = () => { applyCommentMode(); postReviewOverlays(); postHelperOccupancy(); if (typeof syncCanvasFindState === 'function') syncCanvasFindState(); };
      const stageEntry = prep.stage ? { frame: prep.stage.frame, documentId: prep.stage.docId, timer: null, onPromoted: onLoaded } : null;
      if (stageEntry) stagingCanvasState = stageEntry;
      const prevCanvas = canvasEl;
      if (prep.stage) canvasEl = prep.stage.frame;
      try {
        applyCanvasSandbox(true);
        if (stageEntry) {
          stageEntry.frame.onload = () => {
            if (stagingCanvasState !== stageEntry) return;
            clearTimeout(stageEntry.timer);
            stageEntry.timer = setTimeout(() => { if (stagingCanvasState === stageEntry) commitStagingCanvas(stageEntry.documentId); }, 350);
          };
        } else {
          canvasEl.onload = () => { applyCommentMode(); postReviewOverlays(); postHelperOccupancy(); if (typeof syncCanvasFindState === 'function') syncCanvasFindState(); };
          stampCanvas();
        }
        canvasEl.srcdoc = closing >= 0
          ? sourceHtml.slice(0, closing) + addition + sourceHtml.slice(closing)
          : sourceHtml + addition;
      } finally {
        canvasEl = prevCanvas;
      }
    }
    canvasEl.hidden = false;
    noticeEl.hidden = true;
    webFonts.after(received, '', () => renderReceivedCanvas(received, overlayComments));
  }

  // #510: Address opens the same in-document box an edit request uses, at the
  // comment's passage and pre-filled with the prepared instruction; while it
  // is pending, canvas repaints reopen it. The pane compose remains the
  // conflict-decision fallback only.
  let pendingAddressFor = null;
  function postReviewOverlays() {
    if (!commentsEnabledFor(current && current.id)) return;
    const target = canvasEl.contentWindow;
    if (!target) return;
    target.postMessage({
      type: 'papyrus-review-overlay',
      comments: currentReviewOverlays.map((comment, index) => ({
        comment_id: comment.comment_id || comment.id,
        target: comment.target,
        number: index + 1,
      })),
    }, '*');
    // #510: a canvas repaint rebuilds the frame and closes an open Address
    // box; while the Address is pending, every overlay re-arm reopens it at
    // the passage with the prepared instruction.
    if (pendingAddressFor && activeReceivedReview && sameReceivedReview(pendingAddressFor.detail)) {
      const prepared = receivedInstruction(pendingAddressFor.comment);
      target.postMessage({
        type: 'papyrus-open-comment',
        comment_id: String(pendingAddressFor.comment.comment_id),
        text: prepared.message,
      }, '*');
    }
  }

  function commentsEnabledFor(documentId) {
    if (!documentId) return false;
    return localStorage.getItem('papyrus-comments:' + documentId) !== 'off';
  }

  // REQ-PAP-089 / UT-PAP-067: retain state in the pane model, not a replaceable input.
  function updateCommentControl() {
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible){updateChat({comments:{enabled:false,checked:false}});return false;}
    const designOpen = Boolean(window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen());
    const enabled = designOpen ? window.PapyrusDesignWorkspace.commentsEnabled() : commentsEnabledFor(current && current.id);
    updateChat({ comments: {
      enabled: !!current || designOpen,
      checked: enabled,
      title: enabled ? t('review.turnCommentsOff') : t('review.turnCommentsOn'),
    } });
    return enabled;
  }

  function applyCommentMode() {
    updateEditingControl();
    const enabled = updateCommentControl();
    const target = canvasEl.contentWindow;
    if (!target) return;
    const effectiveComments = enabled && !readerViewActive();
    if (!effectiveComments && typeof closeDocumentCommentOverlay === 'function') {
      void closeDocumentCommentOverlay({ detach: true });
    }
    target.postMessage({ type: 'papyrus-comments-enabled', enabled: effectiveComments }, '*');
    // DET-PAP-140 (issue #510): reading received comments shows frames and
    // numbers only — the hover composer stays away; Address opens the box.
    target.postMessage({ type: 'papyrus-composer-enabled', enabled: !activeReceivedReview }, '*');
    if (enabled && currentReviewOverlays.length) setTimeout(postReviewOverlays, 0);
  }

  // REQ-PAP-385 / REQ-PAP-386 / DET-PAP-382 (issue #1484): Recipient view shows
  // the author what recipients of this document can fill in.
  let readerViewCount = '';
  function readerViewAvailable() {
    const designOpen = Boolean(window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen());
    const library = typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible;
    return !!current && !current.immutable && !activeReceivedReview && !designOpen && !library;
  }
  function readerViewEnabledFor(documentId) {
    if (!documentId) return false;
    try { return localStorage.getItem('papyrus-reader-view:' + documentId) === 'on'; } catch (_) { return false; }
  }
  function readerViewActive() {
    return readerViewAvailable() && readerViewEnabledFor(current.id);
  }
  function updateReaderViewControl() {
    const visible = readerViewAvailable();
    const checked = visible && readerViewEnabledFor(current.id);
    updateChat({ readerView: { visible, enabled: visible && !selectedTurnActive(), checked, count: checked ? readerViewCount : '' } });
    return checked;
  }
  function readerViewLabels() {
    return {
      label: t('readerView.label'), locked: t('readerView.locked'),
      lockedByOriginal: t('readerView.lockedByOriginal'),
      open: t('readerView.open'), lock: t('readerView.lock'),
      nothing: t('readerView.nothing'), askField: t('readerView.askField'),
    };
  }
  function applyReaderView() {
    const enabled = updateReaderViewControl();
    const target = canvasEl.contentWindow;
    if (!target) return;
    if (enabled && typeof closeDocumentCommentOverlay === 'function') {
      void closeDocumentCommentOverlay({ detach: true });
    }
    target.postMessage({ type: 'papyrus-reader-view', enabled, labels: readerViewLabels(), inheritedLocks: currentInheritedLockAnchors() }, '*');
    target.postMessage({ type: 'papyrus-comments-enabled', enabled: !enabled && commentsEnabledFor(current && current.id) }, '*');
    postInlineEnabled(!selectedTurnActive());
  }
  // DET-PAP-387: the direct route decides from the stored body and records
  // one history step; the canvas then shows the stored result.
  async function applyReaderAccess(anchor, open) {
    const documentId = current && current.id;
    if (!documentId || current.immutable) return;
    try {
      const saved = await api('/documents/' + documentId + '/reader-access', {
        method: 'POST', ifMatch: true, body: JSON.stringify({ anchor_id: anchor, open }),
      });
      if (!saved || saved.id !== documentId || typeof saved.body_html !== 'string') throw new Error(t('readerView.failed'));
      if (!current || current.id !== documentId) return;
      current = saved;
      currentBody = saved.body_html;
      markDocumentModified(currentBody);
      renderCanvas(false);
      await refreshDocumentHistory({ preserveCanvas: true }).catch(() => {});
      await refreshDocumentVersion().catch(() => {});
      await refreshList().catch(() => {});
    } catch (err) {
      if (current && current.id === documentId) status((err && err.message) || t('readerView.failed'), true);
    }
  }
  chatHooks.readerView = enabled => {
    if (!readerViewAvailable()) return;
    try { localStorage.setItem('papyrus-reader-view:' + current.id, enabled ? 'on' : 'off'); } catch (_) {}
    if (!enabled) readerViewCount = '';
    applyReaderView();
  };

  chatHooks.comments = enabled => {
    if (window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen()) return window.PapyrusDesignWorkspace.setCommentsEnabled(enabled);
    if (!current) return;
    localStorage.setItem('papyrus-comments:' + current.id, enabled ? 'on' : 'off');
    applyCommentMode();
    status(enabled ? t('review.commentsOn') : t('review.commentsOff'));
  };

  // REQ-PAP-380 / DET-PAP-378 (issue #1482): a device-local, per-document
  // Editing choice. Off reuses the suspension the inline editor already honours
  // during conversation work; it is presentation only and never a chat turn.
  function inlineEditingEnabledFor(documentId) {
    if (!documentId) return false;
    return localStorage.getItem('papyrus-inline-editing:' + documentId) !== 'off';
  }

  function updateEditingControl() {
    const designOpen = Boolean(window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen());
    const available = !designOpen && Boolean(current) && !isReceivedDocument() && !current.waiting_drop;
    const checked = available && inlineEditingEnabledFor(current.id);
    updateChat({ editing: {
      visible: !designOpen,
      enabled: available,
      checked,
      title: checked ? t('inlineEditor.turnEditingOff') : t('inlineEditor.turnEditingOn'),
    } });
    return checked;
  }

  chatHooks.editing = async enabled => {
    if (window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen()) return;
    if (!current || isReceivedDocument() || current.waiting_drop) { updateEditingControl(); return; }
    const documentId = current.id;
    // An open passage is saved before Editing turns off; a refused save keeps
    // Editing on with the draft in place (settlement reports the error).
    if (!enabled && !(await settleInlineEdits())) { updateEditingControl(); return; }
    if (!current || current.id !== documentId) { updateEditingControl(); return; }
    localStorage.setItem('papyrus-inline-editing:' + documentId, enabled ? 'on' : 'off');
    updateEditingControl();
    postInlineEnabled(!selectedTurnActive());
    status(enabled ? t('inlineEditor.editingOn') : t('inlineEditor.editingOff'));
  };

  // Comments arrive from the frame; accept them only from OUR canvas window
  let activeDocumentCommentOverlay = null;
  async function closeDocumentCommentOverlay({ detach = false, notifyFrame = true } = {}) {
    const overlay = activeDocumentCommentOverlay;
    if (!overlay) return;
    activeDocumentCommentOverlay = null;
    await overlay.close({ detach });
    if (notifyFrame) canvasEl?.contentWindow?.postMessage({ type: 'papyrus-comment-close' }, '*');
  }

  // (or from the hidden staging frame exclusively for its scroll-restore swap).
  window.addEventListener('message', e => {
    if (typeof stagingCanvasState !== 'undefined' && stagingCanvasState && e.source && e.source === stagingCanvasState.frame.contentWindow) {
      const sd = e.data;
      if (!sd) return;
      if (sd.type === 'papyrus-canvas-ready' && current && sd.document_id === current.id) {
        postCanvasRestore(sd.document_id, stagingCanvasState.frame.contentWindow);
      } else if (sd.type === 'papyrus-canvas-restored') {
        commitStagingCanvas(sd.document_id);
      }
      return;
    }
    if (!e.source || e.source !== canvasEl.contentWindow) return;
    const d = e.data;
    if (!d) return;
    if (d.type === 'papyrus-snapshot-result' && typeof d.requestId === 'string') {
      const resolve = liveSnapshotWaiters.get(d.requestId);
      if (resolve) {
        resolve({
          html: typeof d.html === 'string' ? d.html : '',
          controls: Array.isArray(d.controls) ? d.controls : [],
        });
      }
      return;
    }
    if (d.type === 'papyrus-inline-ready' && inlineOwnerBound(d)) { inlineSession.ready = true; postInlineEnabled(!selectedTurnActive()); return; }
    if (d.type === 'papyrus-inline-dirty' && inlineOwnerBound(d)) {
      inlineSession.dirty = !!d.dirty;
      if (!inlineSession.dirty && !inlineSession.pending && typeof notifyEntryFollowIdle === 'function') notifyEntryFollowIdle();
      return;
    }
    // REQ-PAP-361 / DET-PAP-354: settlement can unblock busy navigation or
    // terminal cleanup; it grants no inline write authority while streaming.
    if (d.type === 'papyrus-inline-flushed' && inlineOwnerBound(d)) {
      const resolve = inlineFlushes.get(d.requestId);
      if (resolve) { inlineFlushes.delete(d.requestId); resolve(d.saved === true); }
      return;
    }
    if (d.type === 'papyrus-inline-edit') { void acceptInlineEdit(d); return; }
    if (d.type === 'papyrus-canvas-view') {
      acceptCanvasView(d);
      return;
    }
    if (d.type === 'papyrus-canvas-ready') {
      if (current && d.document_id === current.id) postCanvasRestore(d.document_id);
      return;
    }
    if (d.type === 'papyrus-reader-view-count') {
      readerViewCount = Number.isInteger(d.count) && d.count >= 0 ? t('readerView.count', { count: d.count }) : '';
      updateReaderViewControl();
      return;
    }
    // REQ-PAP-386 / DET-PAP-387 / DD-188 (issue #1515): one choice opens or
    // locks the selected part directly: no conversation turn, no model.
    if (d.type === 'papyrus-reader-access') {
      if (!readerViewActive() || selectedTurnActive() || typeof d.open !== 'boolean'
          || typeof d.anchor !== 'string' || !/^[0-9a-f]{16}$/.test(d.anchor)) return;
      void applyReaderAccess(d.anchor, d.open);
      return;
    }
    // DET-PAP-380 / DET-PAP-388 (issue #1515): the recipient wrote in an open
    // text block of a received document.
    if (d.type === 'papyrus-recipient-text') {
      if (!current || !current.immutable || activeReceivedReview) return;
      if (typeof d.anchor !== 'string' || !/^[0-9a-f]{16}$/.test(d.anchor)) return;
      if (d.text !== null && typeof d.text !== 'string') return;
      void writeRecipientText(current.id, d.anchor, d.text);
      return;
    }
    if (d.type === 'papyrus-image-drop') {
      void acceptCanvasImageDrop(d);
      return;
    }
    if (d.type === 'papyrus-history-shortcut') {
      const direction = PapyrusHistoryControls.shortcut({ ...d, streaming: selectedTurnActive() }, historyUsesMeta, currentHistory);
      if (direction) void applyDocumentHistory(direction);
      return;
    }
    if (d.type === 'papyrus-canvas-zoom') {
      if (typeof documentZoomInteractionActive === 'function' && documentZoomInteractionActive()) {
        handleZoomBridgeMessage(d);
      }
      return;
    }
    if (d.type === 'papyrus-find-result') {
      if (typeof handleFindBridgeMessage === 'function') handleFindBridgeMessage(d);
      return;
    }
    if (d.type === 'papyrus-find-shortcut') {
      if (typeof documentZoomInteractionActive === 'function' && documentZoomInteractionActive() && typeof handleFindShortcutAction === 'function') {
        handleFindShortcutAction(d.action);
      }
      return;
    }
    if (d.type === 'papyrus-inspect-result') {
      const pendingScreenshot = openScreenshots.get(d.request_id);
      if (pendingScreenshot) {
        if (typeof d.render_generation === 'number' && typeof pendingScreenshot.minGeneration === 'number' && d.render_generation < pendingScreenshot.minGeneration) return;
        const result = d.result || {};
        if (result.error) {
          replyScreenshotError(pendingScreenshot.documentId, d.request_id, result.error);
          return;
        }
        openScreenshots.delete(d.request_id);
        const captureNow = () => {
          const rect = visibleCanvasRect();
          if (!rect || !current || current.id !== pendingScreenshot.documentId) {
            api('/documents/' + pendingScreenshot.documentId + '/canvas-screenshots/' + d.request_id, {
              method: 'POST',
              body: JSON.stringify({ error: 'canvas_unavailable' }),
            }).catch(err => console.warn('[papyrus] screenshot reply failed', err));
            return;
          }
          const ok = postNativeDocumentScreenshot({
            type: 'capture',
            request: {
              protocol_version: 1,
              request_id: d.request_id,
              document_id: pendingScreenshot.documentId,
              rect,
              viewport: result.viewport || null,
              document_height: typeof result.document_height === 'number' ? result.document_height : null,
              clamped: Boolean(result.clamped),
              moved: Boolean(result.moved),
            },
          });
          if (!ok) {
            api('/documents/' + pendingScreenshot.documentId + '/canvas-screenshots/' + d.request_id, {
              method: 'POST',
              body: JSON.stringify({ error: 'host_unavailable' }),
            }).catch(err => console.warn('[papyrus] screenshot host error failed', err));
          }
        };
        if (typeof requestAnimationFrame === 'function') {
          requestAnimationFrame(() => requestAnimationFrame(captureNow));
        } else {
          captureNow();
        }
        return;
      }
      // DET-PAP-072: hand the frame's measurements back to the waiting tool
      // call, against the document the request was made for — `current` may have
      // moved on. A failure to report is itself reported, so the model is never
      // left waiting on a reply that will not come.
      const entry = openInspections.get(d.request_id);
      if (!entry) return;
      if (typeof d.render_generation === 'number' && typeof entry.minGeneration === 'number' && d.render_generation < entry.minGeneration) return;
      const documentId = typeof entry === 'string' ? entry : entry.documentId;
      const result = d.result || {};
      replyInspection(documentId, d.request_id,
        result.error ? { error: result.error } : { report: result });
      return;
    }
    // REQ-PAP-405 / DET-PAP-409 (issue #1533): the document's script hands
    // the reader's request to the conversation. Every request with a seq is
    // answered exactly once; the gesture is checked here too, because the
    // frame's own script could post this message without the helper.
    if (d.type === 'papyrus-chat-send') {
      if (typeof d.seq !== 'number') return;
      const frame = e.source;
      const reply = result => { try { frame.postMessage({ type: 'papyrus-chat-result', seq: d.seq, ...result }, '*'); } catch (_) {} };
      if (typeof isVersionViewActive === 'function' && isVersionViewActive()) { reply({ sent: false, reason: 'read-only' }); return; }
      if (typeof d.text !== 'string' || !d.text.trim()) { reply({ sent: false, reason: 'invalid-text' }); return; }
      if (!navigator.userActivation || !navigator.userActivation.isActive) { reply({ sent: false, reason: 'no-user-gesture' }); return; }
      if (!current || typeof sendDocumentInput !== 'function') { reply({ sent: false, reason: 'not-sent' }); return; }
      void sendDocumentInput(current.id, d.text).then(reply, () => reply({ sent: false, reason: 'not-sent' }));
      return;
    }
    if (d.type === 'papyrus-state-write') {
      // REQ-PAP-175/176: preserve one minimal path operation across the trust
      // boundary. A root snapshot is not a valid message shape.
      // REQ-PAP-382: a received document's writes are answered too; they
      // become the reader's entries rather than document versions.
      if (typeof isVersionViewActive === 'function' && isVersionViewActive()) {
        if (typeof d.seq === 'number') replyStateResult([d.seq], { saved: false, reason: 'read-only' });
        return;
      }
      if (!current || !current.id || (current.immutable && activeReceivedReview)) return;
      if (current.waiting_drop) {
        if (typeof d.seq === 'number') replyStateResult([d.seq], { saved: false, reason: 'waiting-for-drop' });
        return;
      }
      if (d.operation !== 'set' && d.operation !== 'delete') return;
      if (!Array.isArray(d.path) || !d.path.length
          || d.path.some(key => typeof key !== 'string' || !key)) return;
      const hasValue = Object.prototype.hasOwnProperty.call(d, 'value');
      if ((d.operation === 'set') !== hasValue || Object.prototype.hasOwnProperty.call(d, 'state')) return;
      const operation = { op: d.operation, path: d.path.slice() };
      if (d.operation === 'set') {
        try {
          const encoded = JSON.stringify(d.value);
          if (typeof encoded !== 'string') return;
          operation.value = JSON.parse(encoded);
        } catch (_) { return; }
      }
      queueStateWrite(current.id, operation, d.seq);
      return;
    }
    if (d.type === 'papyrus-reveal-done') {
      // DD-054: announce the committed change politely, without moving focus
      // away from wherever the author was writing.
      if (d.generation !== revealGeneration) return;
      // First acknowledgement wins. A retry may be answered more than once, and
      // one committed edit must announce exactly once.
      if (!activeReveal) return;
      activeReveal = null;
      const n = Number(d.revealed) || 0;
      const region = el('reveal-status');
      if (region) {
        const message = n > 0
          ? t('edit.changedRegions', { count: n })
          : t('edit.changed');
        // Clear, then re-present on the next frame. Two edits changing the same
        // number of regions produce an identical string, and assistive
        // technology is inconsistent about re-announcing live-region text that
        // reads the same as before — VoiceOver in particular may stay silent.
        // Emptying first makes the second announcement a genuine change, so it
        // is spoken regardless of which screen reader is listening.
        region.textContent = '';
        afterNextPaint(() => { region.textContent = message; });
      }
      return;
    }
    if (d.type === 'papyrus-review-comment') {
      if (!navigator.userActivation || !navigator.userActivation.isActive) return;
      if (!current || !current.immutable || activeReceivedReview || !commentsEnabledFor(current.id)) return;
      if (typeof d.anchor !== 'string' || typeof d.target_text !== 'string' || typeof d.context !== 'string' || typeof d.text !== 'string') return;
      // DET-PAP-139: every element a reader can select carries an anchor, so
      // this only bites on a document written before anchors existed. Say so
      // rather than capturing a target that could never be resolved.
      if (!/^[0-9a-f]{16}$/.test(d.anchor)) { setReviewStatus(t('review.cannotAnchor'), 'error'); return; }
      // Issue #1010: a second delivery of a save already on its way (a double
      // click, or Enter plus a click) must not become a second comment.
      if (reviewSaveInFlight) return;
      // Retrying the very same comment after a failed save keeps its requestId,
      // so a save the server stored but never acknowledged is not stored twice.
      const prior = pendingReviewTarget;
      const retry = prior && prior.anchor === d.anchor && prior.target_text === d.target_text
        && prior.context === d.context && prior.text === d.text.trim();
      pendingReviewTarget = {
        anchor: d.anchor, target_text: d.target_text, context: d.context, text: d.text.trim(),
        requestId: retry ? prior.requestId : crypto.randomUUID(),
      };
      editingReviewId = null;
      void saveReviewCompose(d.text);
      return;
    }
    if (d.type === 'papyrus-review-resolution' && activeReceivedReview) {
      // The frame re-announces every resolution after each overlay render, and
      // re-rendering the pane reposts the overlays — without this equality
      // guard those two facts are a standing message loop that starves the
      // pane (found by ST-PAP-125 under mirror load). An unchanged resolution
      // is a no-op; a changed one re-renders the pane but never reposts the
      // overlays the frame just painted.
      const id = String(d.comment_id || '');
      const next = { state: d.state, target_html: typeof d.target_html === 'string' ? d.target_html : null };
      const prior = receivedReviewResolutions.get(id);
      if (prior && prior.state === next.state && prior.target_html === next.target_html) return;
      receivedReviewResolutions.set(id, next);
      if (!prior || prior.state !== next.state) {
        showReceivedReviewPane(activeReceivedReview, { repostOverlays: false });
      }
      return;
    }
    if (d.type === 'papyrus-box-request') {
      // #510: the frame pulls its pending open when it is ready — no push
      // timing window against reloads. Occupancy lives in the frame DOM, so a
      // reload must ask for it again or the notes vanish.
      if (typeof postHelperOccupancy === 'function') postHelperOccupancy();
      if (pendingAddressFor && activeReceivedReview && sameReceivedReview(pendingAddressFor.detail)) {
        const prepared = receivedInstruction(pendingAddressFor.comment);
        canvasEl.contentWindow?.postMessage({
          type: 'papyrus-open-comment',
          comment_id: String(pendingAddressFor.comment.comment_id),
          text: prepared.message,
        }, '*');
      }
      return;
    }
    if (d.type === 'papyrus-comment-cancel') {
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      if (pendingAddressFor && pendingAddressFor.restoreChat) setDrawers(false, true);
      pendingAddressFor = null;
      return;
    }
    if (d.type === 'papyrus-comment-rect') {
      if (activeDocumentCommentOverlay && d.rect) activeDocumentCommentOverlay.updatePosition(d.rect);
      return;
    }
    if (d.type === 'papyrus-comment-open') {
      const isAddress = Boolean(d.box_for && pendingAddressFor && activeReceivedReview);
      const isPrivateReview = Boolean(d.reviewMode && !isAddress);
      if (!current || (!isAddress && !commentsEnabledFor(current.id)) || (!d.reviewMode && readerViewActive())) {
        canvasEl.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
        return;
      }
      if (isPrivateReview && (!current.immutable || activeReceivedReview)) {
        canvasEl.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
        return;
      }
      if (!isPrivateReview && !isAddress && isReceivedDocument()) {
        canvasEl.contentWindow.postMessage({ type: 'papyrus-comment-close' }, '*');
        return;
      }
      if (activeDocumentCommentOverlay) void closeDocumentCommentOverlay({ detach: true, notifyFrame: false });
      const openDocId = current.id;
      const commentRef = d.quote
        ? { quote: String(d.quote).slice(0, 240), anchor: d.anchor || null, tag: d.tag || null }
        : null;
      activeDocumentCommentOverlay = createFloatingCommentOverlay({
        rich: !isPrivateReview,
        actionVariant: 'toolbar',
        fieldVariant: 'integrated',
        rows: 3,
        ariaLabel: t('review.commentPill'),
        label: t('review.commentBoxPlaceholder'),
        placeholder: t('review.commentBoxPlaceholder'),
        cancelLabel: t('action.cancel'),
        sendLabel: t(isPrivateReview ? 'action.save' : 'chat.send'),
        skillPickerLabel: t('chat.skillPickerLabel'),
        referencePickerLabel: t('reference.pickerLabel'),
        value: typeof d.initial_text === 'string' ? d.initial_text : '',
        rect: d.rect,
        getAnchorRect: r => {
          const box = canvasEl.getBoundingClientRect();
          return {
            left: box.left + (r?.left || 0),
            top: box.top + (r?.top || 0),
            right: box.left + (r?.right || 0),
            bottom: box.top + (r?.bottom || 0),
          };
        },
        allowReferences: () => !isPrivateReview
          && conversationComposerCapabilities().context
          && (activeConversationBinding().editable || isAddress),
        onCancel: () => {
          activeDocumentCommentOverlay = null;
          canvasEl.contentWindow?.postMessage({ type: 'papyrus-comment-close' }, '*');
          if (pendingAddressFor && pendingAddressFor.restoreChat) setDrawers(false, true);
          pendingAddressFor = null;
          if (activeReceivedReview && currentReviewOverlays.length) postReviewOverlays();
        },
        onSubmit: async payload => {
          activeDocumentCommentOverlay = null;
          canvasEl.contentWindow?.postMessage({ type: 'papyrus-comment-close' }, '*');
          if (!current || current.id !== openDocId || (!isAddress && !commentsEnabledFor(current.id))) return false;
          if (isAddress && pendingAddressFor && activeReceivedReview) {
            const { detail, comment, restoreChat } = pendingAddressFor;
            pendingAddressFor = null;
            if (restoreChat) setDrawers(false, true);
            if (sameReceivedReview(detail)) {
              const message = payload.message.trim() || receivedInstruction(comment).message;
              void submitReceivedAddress(activeReceivedReview, comment, message, {
                ...payload,
                commentReference: commentRef,
              });
            }
            return true;
          }
          if (isPrivateReview) {
            if (!current.immutable || activeReceivedReview || reviewSaveInFlight) return false;
            const anchor = String(d.anchor || '');
            if (!/^[0-9a-f]{16}$/.test(anchor)) { setReviewStatus(t('review.cannotAnchor'), 'error'); return false; }
            const targetText = String(d.target_text || '');
            const contextText = String(d.context || '');
            const text = payload.message.trim();
            const prior = pendingReviewTarget;
            const retry = prior && prior.anchor === anchor && prior.target_text === targetText
              && prior.context === contextText && prior.text === text;
            pendingReviewTarget = {
              anchor, target_text: targetText, context: contextText, text,
              requestId: retry ? prior.requestId : crypto.randomUUID(),
            };
            editingReviewId = null;
            void saveReviewCompose(text);
            return true;
          }
          if (isReceivedDocument() || readerViewActive()) return false;
          if (payload.message.trim() && d.target) {
            void sendChat(
              payload.message,
              d.target,
              payload.skill,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              { skills: payload.skills, mentions: payload.mentions, commentReference: commentRef },
            );
          }
          return true;
        },
      });
      return;
    }
    if (d.type !== 'papyrus-comment') return;
    if (!navigator.userActivation || !navigator.userActivation.isActive) return;
    if (typeof d.text !== 'string' || typeof d.target !== 'string') return;
    if (pendingAddressFor && activeReceivedReview
      && (!d.box_for || String(d.box_for) === String(pendingAddressFor.comment.comment_id))) {
      const { detail, comment, restoreChat } = pendingAddressFor;
      pendingAddressFor = null;
      if (restoreChat) setDrawers(false, true);
      if (sameReceivedReview(detail)) {
        // #510: the frame posts intent; the editor owns the state. A reopen
        // cycle can wipe the frame's textarea — the prepared instruction is
        // the authoritative fallback, so a send can never silently no-op.
        const message = d.text.trim() || receivedInstruction(comment).message;
        void submitReceivedAddress(activeReceivedReview, comment, message);
        return;
      }
    }
    pendingAddressFor = null;
    if (!current || isReceivedDocument() || !commentsEnabledFor(current.id) || readerViewActive()) return;
    if (d.text.trim() && d.target) sendChat(d.text, d.target);
  });
  // Enter opens the comment box for the block currently hovered in the canvas —
  // so the user never has to travel the mouse to the pill (moving toward it used
  // to retarget the selection). The canvas is an opaque-origin frame that rarely
  // holds keyboard focus, so the editor page forwards Enter into it; the frame's
  // openBox is a no-op unless a block is hovered. A target handler may remove
  // its focused control before this bubbling event reaches window (issue #74),
  // so inspect both the original target and the current focus, and honor an
  // action that already consumed the key.
  const isInteractiveKeyTarget = target => target instanceof Element && (
    target.matches('input, textarea, select, button, [contenteditable]:not([contenteditable="false"]), dialog')
    || !!target.closest('input, textarea, select, button, [contenteditable]:not([contenteditable="false"]), dialog')
  );
  let pinchBaseZoom = 1;
  let parentGestureActive = false;
  function handleZoomBridgeMessage(d) {
    if (typeof PapyrusDocumentZoom === 'undefined' || typeof setDocumentZoom !== 'function' || typeof currentDocumentZoom !== 'function') return;
    const action = d && d.action;
    if (action === 'in') {
      setDocumentZoom(PapyrusDocumentZoom.stepIn(currentDocumentZoom()));
    } else if (action === 'out') {
      setDocumentZoom(PapyrusDocumentZoom.stepOut(currentDocumentZoom()));
    } else if (action === 'reset') {
      setDocumentZoom(PapyrusDocumentZoom.DEFAULT);
    } else if (action === 'wheel') {
      setDocumentZoom(PapyrusDocumentZoom.scaleByWheel(currentDocumentZoom(), Number(d.deltaY)), { deferPersist: true, silent: true });
    } else if (action === 'pinch-start') {
      pinchBaseZoom = currentDocumentZoom();
    } else if (action === 'pinch') {
      setDocumentZoom(PapyrusDocumentZoom.scaleByFactor(pinchBaseZoom, Number(d.scale)), { deferPersist: true, silent: true });
    } else if (action === 'pinch-end') {
      if (typeof flushDocumentZoomPersist === 'function') flushDocumentZoomPersist();
    }
  }
  window.addEventListener('keydown', e => {
    if (typeof PapyrusDocumentZoom === 'undefined') return;
    if (typeof documentZoomInteractionActive !== 'function' || !documentZoomInteractionActive()) return;
    const action = PapyrusDocumentZoom.shortcutAction(e);
    if (!action) return;
    e.preventDefault();
    handleZoomBridgeMessage({ action });
  });
  window.addEventListener('keydown', e => {
    if (typeof PapyrusDocumentFind === 'undefined') return;
    if (typeof documentZoomInteractionActive !== 'function' || !documentZoomInteractionActive()) return;
    const findOpen = typeof isDocumentFindOpen === 'function' && isDocumentFindOpen();
    const action = PapyrusDocumentFind.shortcutAction(e, { findOpen });
    if (!action) return;
    if (action === 'close' && e.target !== el('document-find-input')) {
      const active = document.activeElement;
      if (active && active !== document.body && active !== document.documentElement && !el('document-find-host')?.contains(active)) return;
    }
    e.preventDefault();
    if (typeof handleFindShortcutAction === 'function') handleFindShortcutAction(action);
  });
  const documentViewportEl = document.querySelector('.document-viewport');
  if (documentViewportEl) {
    documentViewportEl.addEventListener('wheel', e => {
      if (e.defaultPrevented || !(e.ctrlKey || e.metaKey)) return;
      if (typeof documentZoomInteractionActive !== 'function' || !documentZoomInteractionActive()) return;
      e.preventDefault();
      handleZoomBridgeMessage({ action: 'wheel', deltaY: e.deltaY });
    }, { passive: false });
    documentViewportEl.addEventListener('gesturestart', e => {
      if (typeof documentZoomInteractionActive !== 'function' || !documentZoomInteractionActive()) return;
      e.preventDefault();
      parentGestureActive = true;
      handleZoomBridgeMessage({ action: 'pinch-start' });
    }, { passive: false });
    documentViewportEl.addEventListener('gesturechange', e => {
      if (!parentGestureActive) return;
      e.preventDefault();
      handleZoomBridgeMessage({ action: 'pinch', scale: e.scale });
    }, { passive: false });
    documentViewportEl.addEventListener('gestureend', e => {
      if (!parentGestureActive) return;
      e.preventDefault();
      parentGestureActive = false;
      handleZoomBridgeMessage({ action: 'pinch-end' });
    }, { passive: false });
  }
  window.addEventListener('keydown', e => {
    const direction = PapyrusHistoryControls.shortcut({
      key: e.key, metaKey: e.metaKey, ctrlKey: e.ctrlKey, shiftKey: e.shiftKey,
      altKey: e.altKey, defaultPrevented: e.defaultPrevented, streaming: selectedTurnActive(),
      dialogOpen: !!document.querySelector('dialog[open]'),
      targetInteractive: isInteractiveKeyTarget(e.target) || isInteractiveKeyTarget(document.activeElement),
    }, historyUsesMeta, currentHistory);
    if (!direction) return;
    e.preventDefault();
    void applyDocumentHistory(direction);
  });
  window.addEventListener('keydown', e => {
    if (e.key !== 'Enter' || !current || e.defaultPrevented || !commentsEnabledFor(current.id)) return;
    if (isInteractiveKeyTarget(e.target) || isInteractiveKeyTarget(document.activeElement)) return;
    const w = canvasEl.contentWindow;
    if (w) w.postMessage({ type: 'papyrus-open-comment' }, '*');
  });
  let chatControlsEnabled = true;
  function updateSourceManagerState() {
    const button = el('chat-source-manage');
    // REQ-PAP-088 (DD-112): attaching and managing sources is model-
    // independent — the manager never closes over the selected model's
    // (reading) capability. The compatibility explanation beside it says
    // what the model cannot do; the button stays the author's.
    const owner=activeConversationBinding();
    button.disabled = !chatControlsEnabled || !owner.id || !owner.editable;
    button.dataset.disabledReason =
      !owner.id ? 'no-document' : !owner.editable ? 'immutable' : !chatControlsEnabled ? 'active-request' : '';
  }
  // Disabling a focused control drops focus to the body. This gate is the one
  // place that disables the composer, so it is the one place that remembers
  // whose focus it took and hands it back (REQ-PAP-091 / ST-PAP-071 — "chat
  // keeps keyboard focus"); every disable/enable pair inherits the behavior,
  // including the create-document-by-chat path that disables before a turn.
  let composerFocusTaken = false;
  function setChatEnabled(enabled) {
    if (!enabled && chatControlsEnabled) {
      composerFocusTaken = document.activeElement === el('chatinput');
    }
    chatControlsEnabled = enabled;
    updateChatComposer({ disabled: !enabled, busy: selectedComposerBusy(),
      submissionBlocked: Boolean(selectedTurnActive() || !selectedModelIsAvailable()),
    });
    updateSourceManagerState();
    // Restore only once the turn is over: a mid-turn re-enable (opening
    // another document while streaming) must neither consume the memory nor
    // move focus — the end-of-turn enable does both.
    if (enabled && composerFocusTaken && !streaming) {
      composerFocusTaken = false;
      const active = document.activeElement;
      const meaningful = active && active !== document.body && active !== document.documentElement
        && active !== el('chatpane')
        && active.matches('a[href], button, input, textarea, select, [contenteditable="true"], [tabindex]:not([tabindex="-1"])');
      // Reclaim only neutral focus left by disabling/remounting. A control the
      // author deliberately chose during the turn remains untouched.
      if (!meaningful) ensureChatComposer().focus();
    }
  }

  // ---- Exact-version review sidebar (REQ-PAP-078 / DET-PAP-048 / DET-PAP-268) ----
  // The pane is one composition, re-rendered from this model. Callers hold
  // comment descriptors; reviewPane builds every tile (issue #502).
  const reviewModel = {
    open: false,
    labels: {},
    count: '',
    sourceTitle: '',
    sourceMeta: '',
    comments: [],
    empty: null,
    message: null,
    messageKind: 'info',
    actions: {},
    focusComposer: false,
  };
  let reviewEl = document.querySelector('[data-surface-mount="review"]');

  function reviewLabels() {
    return {
      heading: t('review.heading'),
      clone: t('review.clone'),
      share: t('review.share'),
    };
  }

  function focusReviewComposer() {
    const field = reviewEl && reviewEl.querySelector('#review-list .comment-compose textarea');
    if (!field) return;
    field.focus();
    if (editingReviewId) field.select();
  }

  function bindReviewGestures() {
    const list = reviewEl && reviewEl.querySelector('#review-list');
    if (!list) return;
    reviewModel.comments.forEach((descriptor, index) => {
      if (!descriptor.deletable && !descriptor.edit) return;
      const row = list.children[index];
      if (!row || !row.classList.contains('review-list-row')) return;
      const tile = row.querySelector('.review-comment') || row.children[row.children.length - 1];
      attachReviewSwipe(row, tile, descriptor);
    });
  }

  function renderReview() {
    const next = Signal.reviewPane({
      document,
      labels: reviewModel.labels,
      count: reviewModel.count,
      sourceTitle: reviewModel.sourceTitle,
      sourceMeta: reviewModel.sourceMeta,
      comments: reviewModel.comments,
      empty: reviewModel.empty,
      message: reviewModel.message,
      messageKind: reviewModel.messageKind,
      actions: reviewModel.actions,
      hidden: !reviewModel.open,
    });
    const active = document.activeElement && reviewEl.contains && reviewEl.contains(document.activeElement)
      ? document.activeElement.id : null;
    reviewEl.replaceWith(next);
    reviewEl = next;
    bindReviewGestures();
    if (reviewModel.focusComposer) {
      reviewModel.focusComposer = false;
      focusReviewComposer();
    } else if (active) {
      const successor = next.querySelector('#' + CSS.escape(active));
      if (successor) successor.focus();
    }
  }

  renderReview();

  function setReviewStatus(message = '', kind = 'info') {
    reviewModel.message = message || null;
    reviewModel.messageKind = kind;
    if (reviewEl) renderReview();
  }

  function showReviewPane() {
    el('chat-tools').hidden = false;
    el('chatlog').hidden = true;
    el('chatform').hidden = true;
    reviewModel.open = true;
    renderReview();
  }

  function hideReviewPane() {
    if (closeReceivedComposer) closeReceivedComposer();
    receivedReviewResolutions.clear();
    activeReceivedReview = null;
    pendingReviewTarget = null;
    editingReviewId = null;
    addressingCommentId = null;
    addressDraft = '';
    pendingShareIds = [];
    localReviewComments = [];
    currentReviewOverlays = [];
    reviewModel.open = false;
    reviewModel.comments = [];
    reviewModel.empty = null;
    reviewModel.message = null;
    reviewModel.actions = {};
    renderReview();
    el('chat-tools').hidden = false;
    el('chatlog').hidden = false;
    el('chatform').hidden = false;
  }

  function reviewBadgeModel(state) {
    if (state === 'private') return undefined;
    const variants = { sending: 'live', delivered: 'success', failed: 'error' };
    const labels = { sending: t('share.sending'), delivered: t('review.stateShared'), failed: t('share.deliveryFailed') };
    return { variant: variants[state] || 'info', text: labels[state] || state };
  }

  function focusReviewComment(commentId) {
    if (!canvasEl.contentWindow) return;
    canvasEl.contentWindow.postMessage({ type: 'papyrus-review-focus', comment_id: commentId }, '*');
  }

  function cancelReviewCompose() {
    pendingReviewTarget = null;
    editingReviewId = null;
    renderLocalReviews();
  }

  async function saveReviewCompose(value) {
    if (!current || !current.immutable || (!pendingReviewTarget && !editingReviewId)) return;
    const text = String(value || '').trim();
    if (!text) return;
    // Issue #1010: one save at a time; a repeated Save while this one is
    // waiting for the server is the same save, not another comment.
    if (reviewSaveInFlight) return;
    reviewSaveInFlight = true;
    try {
      if (editingReviewId) {
        await api('/documents/' + current.id + '/reviews/' + encodeURIComponent(editingReviewId), {
          method: 'PUT', body: JSON.stringify({ text }),
        });
      } else {
        await api('/documents/' + current.id + '/reviews', {
          method: 'POST', body: JSON.stringify({ ...pendingReviewTarget, text }),
        });
      }
      pendingReviewTarget = null;
      editingReviewId = null;
      await refreshLocalReviews();
      setReviewStatus(t('review.saved'), 'info');
    } catch (error) { setReviewStatus(error.message, 'error'); }
    finally { reviewSaveInFlight = false; }
  }

  function startReviewEdit(comment, number) {
    if (comment.state !== 'private' && comment.state !== 'failed') return;
    editingReviewId = comment.id;
    pendingReviewTarget = null;
    reviewModel.focusComposer = true;
    renderLocalReviews();
    focusReviewComment(comment.id);
    void number;
  }

  async function deleteReviewComment(comment, number) {
    const delivered = comment.state === 'delivered';
    const detail = delivered ? t('review.deleteDeliveredDetail') : t('confirm.cannotUndo');
    if (!(await appConfirm(detail, t('confirm.yesDelete'), t('confirm.noKeep'), 'danger-primary', true, t('review.deleteTitle', { number })))) return false;
    const result = await api('/documents/' + current.id + '/reviews/' + encodeURIComponent(comment.id), { method: 'DELETE' });
    if (editingReviewId === comment.id) editingReviewId = null;
    await refreshLocalReviews();
    setReviewStatus(result.comment.state === 'delivered'
      ? t('review.deletedLocally')
      : t('review.deletedComment', { number }), 'info');
    return true;
  }

  function attachReviewSwipe(row, tile, descriptor) {
    const comment = descriptor.comment;
    const number = descriptor.number;
    if (!comment) return;
    let startX = 0, startY = 0, dx = 0, tracking = false, swiping = false;
    let pressTimer = null;
    const background = row.querySelector('.swipe-act');
    row.addEventListener('pointerdown', event => {
      tracking = true; swiping = false; dx = 0; startX = event.clientX; startY = event.clientY;
      tile.classList.remove('snap'); delete tile.dataset.swiped;
      clearTimeout(pressTimer);
      if (descriptor.edit) {
        pressTimer = setTimeout(() => {
          if (!tracking || swiping) return;
          tracking = false; tile.dataset.swiped = '1';
          startReviewEdit(comment, number);
        }, 500);
      }
    });
    row.addEventListener('pointermove', event => {
      if (!tracking) return;
      const mx = event.clientX - startX, my = event.clientY - startY;
      if (!swiping) {
        if (Math.abs(mx) >= SWIPE_INTENT || Math.abs(my) >= SWIPE_INTENT) clearTimeout(pressTimer);
        if (mx > -SWIPE_INTENT || Math.abs(mx) <= Math.abs(my)) return;
        swiping = true; row.setPointerCapture(event.pointerId);
      }
      dx = Math.min(0, mx);
      tile.style.transform = 'translateX(' + dx + 'px)';
      if (background) background.style.opacity = Math.min(1, Math.abs(dx) / SWIPE_COMMIT);
    });
    async function finish(event) {
      clearTimeout(pressTimer);
      if (!tracking) return;
      tracking = false;
      if (!swiping) return;
      tile.dataset.swiped = '1'; tile.classList.add('snap');
      if (Math.abs(dx) >= SWIPE_COMMIT && descriptor.deletable) {
        await deleteReviewComment(comment, number).catch(error => setReviewStatus(error.message, 'error'));
      }
      tile.style.transform = '';
      if (background) background.style.opacity = 0;
      if (row.hasPointerCapture(event.pointerId)) row.releasePointerCapture(event.pointerId);
    }
    row.addEventListener('pointerup', finish);
    row.addEventListener('pointercancel', finish);
  }

  function receivedDecision(detail, commentId) {
    const found = (detail.decisions || []).find(item => item.comment_id === commentId);
    return found ? found.state : 'unresolved';
  }

  function receivedReviewCount(detail) {
    const unresolved = detail.review.envelope.payload.comments.filter(comment =>
      receivedDecision(detail, comment.comment_id) === 'unresolved').length;
    return t('review.unresolvedCount', { count: unresolved });
  }

  // Issue #1089: decisions and the refreshes around them never cross. A
  // decision ends the Address refetch, and no refresh begun before it may
  // install older decisions afterwards (DET-PAP-180).
  let receivedDecisionGeneration = 0;
  let receivedReviewRefresh = 0;
  async function setReceivedDecision(detail, comment, decision) {
    receivedDecisionGeneration += 1;
    receivedReviewRefresh += 1;
    const result = await api(
      '/reviews/' + encodeURIComponent(detail.review.envelope.payload.envelope_id)
        + '/comments/' + encodeURIComponent(comment.comment_id) + '/decision',
      { method: 'PUT', body: JSON.stringify({ decision }) }
    );
    const target = sameReceivedReview(detail) ? activeReceivedReview : detail;
    target.decisions = result.decisions || [];
    target.unresolved_count = result.unresolved_count;
    sharingNotification.setUnresolved(result.unresolved_count);
    renderSharingNotification();
    showReceivedReviewPane(target);
  }

  // The addressed decision is recorded in the turn's commit block, which can
  // still be finishing when the streamed reply resolves: await it with a
  // bounded refetch, but stop as soon as the author decides again.
  async function awaitRecordedDecision(envelopeId, commentId) {
    const generation = receivedDecisionGeneration;
    for (let attempt = 0; attempt < 8; attempt += 1) {
      if (generation !== receivedDecisionGeneration) return;
      await openReceivedReview(envelopeId);
      if (generation !== receivedDecisionGeneration) return;
      const landed = (activeReceivedReview?.decisions || [])
        .some(item => item.comment_id === commentId && item.state !== 'unresolved');
      if (landed || activeReceivedReview?.review?.envelope?.payload?.envelope_id !== envelopeId) return;
      await new Promise(resolve => setTimeout(resolve, 400));
    }
  }

  function receivedInstruction(comment) {
    return PapyrusReviewActions.instruction(
      comment,
      receivedReviewResolutions.get(comment.comment_id),
      {
        resolved: values => t('review.addressPrompt', values),
        removed: values => t('review.addressRemovedPrompt', values),
      }
    );
  }


  function openReceivedAddress(detail, comment) {
    const target = canvasEl.contentWindow;
    if (detail.viewing === 'current' && target) {
      const prepared = receivedInstruction(comment);
      // #510: below the drawer breakpoint the conversation pane covers the
      // document, so the box would open behind it. Addressing means editing
      // the passage where it sits — reveal it, and put the review list back
      // when the box is done, or the reader is stranded in the document.
      // Addressing a second comment while a box is already open must not
      // forget the drawer the reader came from — the flag belongs to the
      // Address session, not to one box.
      const restoreChat = (pendingAddressFor && pendingAddressFor.restoreChat)
        || document.body.classList.contains('chat-open');
      pendingAddressFor = { detail, comment, restoreChat };
      setDrawers(false, false);
      target.postMessage({
        type: 'papyrus-open-comment',
        comment_id: String(comment.comment_id),
        text: prepared.message,
      }, '*');
      return;
    }
    openReceivedAddressInPane(detail, comment);
  }
  function openReceivedAddressInPane(detail, comment) {
    if (closeReceivedComposer) closeReceivedComposer();
    const prepared = receivedInstruction(comment);
    addressingCommentId = comment.comment_id;
    addressDraft = prepared.message;
    addressBusy = false;
    addressConflict = null;
    closeReceivedComposer = () => {
      addressingCommentId = null;
      addressDraft = '';
      if (closeReceivedComposer) closeReceivedComposer = null;
    };
    reviewModel.focusComposer = true;
    showReceivedReviewPane(detail);
  }

  // sendChat's done branch refetches the review and replaces the detail
  // object mid-flight, so continuations must compare by envelope identity —
  // an object-identity guard silently skips the post-success render
  // (found by ST-PAP-153 in the gate).
  function sameReceivedReview(detail) {
    return activeReceivedReview
      && activeReceivedReview.review.envelope.payload.envelope_id === detail.review.envelope.payload.envelope_id;
  }

  async function submitReceivedAddress(detail, comment, value, richPayload = null) {
    const prepared = receivedInstruction(comment);
    const message = String(value || '').trim();
    if (!message) return;
    addressDraft = message;
    addressBusy = true;
    addressConflict = null;
    showReceivedReviewPane(detail, { repostOverlays: false });
    // REQ-PAP-200 / issue #1049 (owner decision): an Address sent while the
    // previous answer for this document is still running or finishing is kept
    // and sent once that answer has fully finished, never dropped. No deadline;
    // if the author has left this review or document meanwhile, send nothing.
    const documentId = current && current.id;
    const runningTurn = () => contentTurnSession || documentTurns.get(documentTurnKey(activeFingerprint, documentId));
    for (let running = runningTurn(); running; running = runningTurn()) await running.finished;
    if (!sameReceivedReview(detail) || !current || current.id !== documentId) { addressBusy = false; return; }
    const outcome = await sendChat(
      message,
      prepared.target,
      richPayload?.skill || null,
      message,
      null,
      { envelope_id: detail.review.envelope.payload.envelope_id, comment_id: comment.comment_id },
      null,
      null,
      null,
      null,
      richPayload ? {
        skills: richPayload.skills,
        mentions: richPayload.mentions,
        commentReference: richPayload.commentReference || null,
      } : null,
    );
    addressBusy = false;
    if (outcome && outcome.conflict) {
      addressingCommentId = comment.comment_id;
      addressDraft = message;
      addressConflict = { conflict: outcome.conflict, instruction: message };
      if (sameReceivedReview(detail)) showReceivedReviewPane(activeReceivedReview, { repostOverlays: false });
      return;
    }
    if (outcome && outcome.changed) {
      addressingCommentId = null;
      addressDraft = '';
      closeReceivedComposer = null;
      // Await the recorded decision rather than rendering a pre-decision
      // snapshot (found by ST-PAP-153 under gate timing).
      if (sameReceivedReview(detail)) {
        await awaitRecordedDecision(detail.review.envelope.payload.envelope_id, comment.comment_id);
        return;
      }
    }
    if (sameReceivedReview(detail)) showReceivedReviewPane(activeReceivedReview, { repostOverlays: false });
  }

  function resolutionBadge(comment) {
    const resolution = receivedReviewResolutions.get(comment.comment_id);
    const states = {
      unchanged: ['success', 'review.targetUnchanged'],
      revised: ['caution', 'review.targetRevised'],
      anchored: ['success', 'review.targetAnchored'],
      removed: ['outline', 'review.targetRemoved'],
    };
    const attributes = { 'data-review-resolution': String(comment.comment_id || '') };
    if (!resolution) return { variant: 'live', text: t('review.checkingTarget'), attributes };
    const [tone, key] = states[resolution.state] || states.removed;
    return { variant: tone, text: t(key), attributes };
  }

  function localCommentDescriptors() {
    const descriptors = localReviewComments.map((comment, index) => {
      const number = index + 1;
      const canEdit = comment.state === 'private' || comment.state === 'failed';
      const editing = editingReviewId === comment.id;
      return {
        number,
        text: comment.text,
        badge: reviewBadgeModel(comment.state),
        deletable: comment.state !== 'sending',
        deleteLabel: t('docactions.deleteCaps'),
        comment,
        edit: canEdit && !editing && !pendingReviewTarget ? {
          onEdit: () => startReviewEdit(comment, number),
        } : undefined,
        editing: editing ? {
          value: comment.text,
          cancelLabel: t('action.cancel'),
          saveLabel: t('review.saveChanges'),
          onCancel: cancelReviewCompose,
          onSave: saveReviewCompose,
        } : undefined,
        onOpen: () => focusReviewComment(comment.id),
      };
    });
    return descriptors;
  }

  function receivedCommentDescriptors(detail) {
    const payload = detail.review.envelope.payload;
    return payload.comments.map((comment, index) => {
      const number = index + 1;
      const resolution = receivedReviewResolutions.get(comment.comment_id);
      const decision = receivedDecision(detail, comment.comment_id);
      const addressing = addressingCommentId === comment.comment_id;
      return {
        number,
        text: comment.text,
        badge: resolutionBadge(comment),
        target: t('review.signedBy', { author: shortIdentity(payload.commenter), version: payload.source.version }),
        captured: comment.target && comment.target.context
          ? t('review.commenterSaw', { text: comment.target.context }) : undefined,
        capturedId: comment.comment_id,
        passage: resolution && resolution.state,
        decision: detail.canViewCurrent && !addressing ? {
          state: decision,
          addressLabel: t('review.address'),
          acknowledgeLabel: t('review.acknowledge'),
          reopenLabel: t('review.reopen'),
          label: t(decision === 'addressed' ? 'review.addressed' : 'review.acknowledged'),
          onAddress: () => openReceivedAddress(detail, comment),
          onAcknowledge: () => setReceivedDecision(detail, comment, 'acknowledged')
            .catch(error => setReviewStatus(error.message, 'error')),
          onReopen: () => setReceivedDecision(detail, comment, 'unresolved')
            .catch(error => setReviewStatus(error.message, 'error')),
        } : undefined,
        editing: addressing ? {
          value: addressDraft,
          cancelLabel: t('action.cancel'),
          saveLabel: t('chat.send'),
          busy: addressBusy,
          conflict: addressConflict ? (() => {
            const names = (addressConflict.conflict.affected || []).map(item => '“' + item.text + '”').join(', ');
            return {
              text: addressConflict.error || t('review.anchorConflict', { comments: names }),
              kind: addressConflict.error ? 'error' : 'info',
              reviseLabel: t('review.reviseEdit'),
              applyLabel: t('review.applyAnyway'),
              busy: addressBusy,
              onRevise: () => {
                addressDraft = addressConflict.instruction + '\n\n' + t('review.preserveAffected', { comments: names });
                addressConflict = null;
                reviewModel.focusComposer = true;
                showReceivedReviewPane(detail, { repostOverlays: false });
              },
              onApply: async () => {
                addressBusy = true;
                showReceivedReviewPane(detail, { repostOverlays: false });
                try {
                  await api('/reviews/actions/' + encodeURIComponent(addressConflict.conflict.token) + '/apply', {
                    method: 'POST', ifMatch: true, ifMatchDocumentId: detail.current_document.id,
                  });
                  // The address is done: clear its state before the refetched
                  // render, or the rebuilt pane faithfully re-renders the busy
                  // conflict editor forever (found by ST-PAP-153 in the gate).
                  addressingCommentId = null;
                  addressDraft = '';
                  addressBusy = false;
                  addressConflict = null;
                  closeReceivedComposer = null;
                  await openReceivedReview(detail.review.envelope.payload.envelope_id);
                } catch (error) {
                  addressBusy = false;
                  addressConflict = { ...addressConflict, error: error.message };
                  if (sameReceivedReview(detail)) showReceivedReviewPane(activeReceivedReview, { repostOverlays: false });
                }
              },
            };
          })() : undefined,
          onCancel: () => {
            if (closeReceivedComposer) closeReceivedComposer();
            addressConflict = null;
            addressBusy = false;
            showReceivedReviewPane(detail);
          },
          onSave: (value) => submitReceivedAddress(detail, comment, value),
        } : undefined,
        onOpen: () => focusReviewComment(comment.comment_id),
      };
    });
  }

  function renderLocalReviews() {
    const shareable = localReviewComments.filter(comment => comment.state === 'private' || comment.state === 'failed');
    const comments = localCommentDescriptors();
    reviewModel.labels = { ...reviewLabels() };
    reviewModel.count = t('review.commentCount', { count: localReviewComments.length });
    reviewModel.comments = comments;
    reviewModel.empty = comments.length ? null : t('review.emptyHint');
    reviewModel.actions = {
      share: { enabled: shareable.length > 0, onClick: openReviewShare },
    };
    renderReview();
  }

  async function refreshLocalReviews() {
    if (!current || !current.immutable || activeReceivedReview) return;
    const id = current.id;
    const fingerprint = activeFingerprint;
    const comments = await api('/documents/' + id + '/reviews');
    // REQ-PAP-244 / UT-PAP-351: a late projection belongs to its original owner.
    if (!current || current.id !== id || activeFingerprint !== fingerprint || activeReceivedReview) return;
    localReviewComments = comments;
    if (reviewModel.message === t('review.sendingDirect')
        && !comments.some(comment => comment.state === 'sending')) {
      reviewModel.message = null;
    }
    currentReviewOverlays = localReviewComments.slice();
    renderLocalReviews();
    postReviewOverlays();
  }

  async function showLocalReviewPane(document) {
    activeReceivedReview = null;
    editingReviewId = null;
    addressingCommentId = null;
    pendingShareIds = [];
    const root = document.pedigree && document.pedigree.root;
    reviewModel.sourceTitle = document.title;
    const peer = root && reviewPeersByIdentity.get(root.node);
    const origin = String(document.author_label || '').trim()
      || String(peer && peer.label || '').trim();
    reviewModel.sourceMeta = origin && root
      ? t('share.fromOrigin', { origin }) + ' · ' + t('verify.version', { version: root.version })
      : root
        ? t('docactions.immutableReceived') + ' · ' + t('verify.version', { version: root.version })
        : t('review.immutableReceivedDoc');
    reviewModel.message = t('readerEntries.localNote');
    reviewModel.messageKind = 'info';
    showReviewPane();
    await refreshLocalReviews();
  }

  function showReceivedReviewPane(detail, { repostOverlays = true } = {}) {
    const payload = detail.review.envelope.payload;
    const commenter = (reviewPeersByIdentity.get(payload.commenter)?.label || shortIdentity(payload.commenter)).toUpperCase();
    reviewModel.labels = { ...reviewLabels(), heading: t('review.headingFrom', { name: commenter }) };
    reviewModel.count = receivedReviewCount(detail);
    reviewModel.sourceTitle = t('review.commentCount', { count: payload.comments.length });
    reviewModel.sourceMeta = t('review.verifiedKeyMeta', { key: payload.commenter, version: payload.source.version });
    reviewModel.comments = receivedCommentDescriptors(detail);
    reviewModel.empty = null;
    reviewModel.message = detail.canViewCurrent ? t('review.workingInCurrentDraft') : t('review.sourceUnavailable');
    reviewModel.messageKind = 'info';
    reviewModel.actions = {
      viewToggle: detail.canViewCurrent ? {
        text: detail.viewing === 'current'
          ? t('review.showReviewedVersion', { version: payload.source.version })
          : t('review.showCurrentDraft'),
        onClick: () => {
          detail.viewing = detail.viewing === 'current' ? 'reviewed' : 'current';
          paintReceivedReview();
          showReceivedReviewPane(detail);
        },
      } : undefined,
    };
    showReviewPane();
    if (repostOverlays) postReviewOverlays();
  }

  // REQ-PAP-156 / DET-PAP-140: which document a review is read in. Anchors
  // persist across versions, so a comment written against version n resolves
  // in the draft the author is actually working on — the whole point of the
  // change, and what stops "clone the reviewed version and lose the work you
  // did since" from being the only way to act on feedback. The exact reviewed
  // artifact stays one control away and stays independently verifiable; it is
  // still what the commenter saw, and the surface never blurs the two.
  function paintReceivedReview() {
    const detail = activeReceivedReview;
    if (!detail) return;
    const payload = detail.review.envelope.payload;
    if (detail.viewing === 'current') {
      currentReviewOverlays = payload.comments.slice();
      renderCanvas(false);
    } else {
      renderReceivedCanvas(detail.source_html, payload.comments);
    }
    showDocumentVersion(detail.viewing === 'current'
      ? t('review.readingCurrentDraft', { version: payload.source.version })
      : t('review.reviewedVersion', { version: payload.source.version }), 'info');
  }

  async function openReceivedReview(envelopeId) {
    const ticket = beginDocumentPresentation();
    const gated = typeof receivedReviewRefresh === 'number';
    const refresh = gated ? ++receivedReviewRefresh : 0;
    const fresh = () => !gated || refresh === receivedReviewRefresh;
    const detail = await api('/reviews/' + encodeURIComponent(envelopeId));
    if (!documentPresentationIsCurrent(ticket) || !fresh()) return;
    const payload = detail.review.envelope.payload;
    const sourceDocument = detail.current_document && !detail.current_document.immutable
      ? await api('/documents/' + detail.current_document.id)
      : detail.current_document;
    if (!documentPresentationIsCurrent(ticket) || !fresh()) return;
    detail.current_document = sourceDocument;
    activeReceivedReview = detail;
    detail.canViewCurrent = !!sourceDocument && !sourceDocument.immutable;
    detail.viewing = detail.canViewCurrent ? 'current' : 'reviewed';
    current = sourceDocument || {
      id: payload.source.document_id,
      title: payload.source.document_id,
      design: designEl.value,
      immutable: true,
    };
    currentBody = sourceDocument ? sourceDocument.body_html : '';
    currentPublication = null;
    updateHeader({ title: current.title });
    if (sourceDocument) updateHeader({ designSelect: { value: sourceDocument.design } });
    paintReceivedReview();
    setDocEnabled(detail.canViewCurrent);
    setChatEnabled(false);
    el('clone-btn').title = t('review.cloneReviewedTitle');
    el('clone-btn').setAttribute('aria-label', t('review.cloneReviewedTitle'));
    showReceivedReviewPane(detail);
    headerHooks.leaveSharing?.();
    // DET-PAP-180: Address already closed this drawer so the in-document box
    // can be clicked. A review refresh that is still finishing — including the
    // refetch after the previous Address — must not put it back on top.
    if (!pendingAddressFor) setDrawers(false, true);
    await refreshList();
    if (!documentPresentationIsCurrent(ticket)) return;
    dismissLibrary();
    status(t('review.openedReview', { version: payload.source.version }));
  }

  function renderReviewShareDialog(model) {
    const previous = el('review-share-dialog');
    return window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'review-share-dialog',
      state: 'Review comments',
      mode: 'application',
      model,
      actions: {
        share: submitReviewShare,
        close: () => { pendingShareIds = []; },
      },
    });
  }
  renderReviewShareDialog({
    className: 'dialog--wide',
    titleId: 'review-share-title',
    closeLabel: t('action.close'),
    title: t('reviewShare.title'),
    recipientName: t('review.documentAuthorUpper'),
    comments: [],
    copy: {
      eyebrow: t('reviewShare.eyebrow'), ready: t('reviewShare.ready'),
      comments: t('reviewShare.commentsIncluded'), details: t('reviewShare.details'),
      document: t('reviewShare.document'), version: t('reviewShare.version'),
      recipient: t('reviewShare.recipient'), identity: t('reviewShare.identity'),
      delivery: t('reviewShare.delivery'), share: t('reviewShare.share'),
    },
  });

  async function openReviewShare() {
    if (!current || !current.immutable) return;
    const root = current.pedigree.root;
    const selected = localReviewComments.filter(comment => comment.state === 'private' || comment.state === 'failed');
    if (!selected.length) return;
    pendingShareIds = selected.map(comment => comment.id);
    let peers = [];
    try { peers = await api('/peers'); } catch (_) { /* local name is optional */ }
    const peer = peers.find(candidate => candidate.identity === root.node);
    const recipientName = String(current.author_label || '').trim()
      || String(peer && peer.label || '').trim()
      || t('review.documentAuthorLower');
    const dialog = renderReviewShareDialog({
      className: 'dialog--wide',
      titleId: 'review-share-title',
      closeLabel: t('action.close'),
      title: t('review.shareTitle', { count: selected.length, recipient: recipientName }),
      documentTitle: current.title,
      version: t('verify.version', { version: root.version }),
      recipientName,
      recipientSupporting: t('review.willReceive', { name: recipientName }),
      recipientIdentity: root.node,
      comments: selected.map((comment, index) => ({
        title: String(index + 1),
        detail: comment.text,
      })),
      copy: {
        eyebrow: t('reviewShare.eyebrow'),
        ready: t('reviewShare.ready'),
        comments: t('reviewShare.commentsIncluded'),
        details: t('reviewShare.details'),
        document: t('reviewShare.document'),
        version: t('reviewShare.version'),
        recipient: t('reviewShare.recipient'),
        identity: t('reviewShare.identity'),
        delivery: t('reviewShare.delivery'),
        share: t('reviewShare.share'),
      },
    });
    dialog.showModal();
  }

  async function submitReviewShare() {
    if (!current || !pendingShareIds.length) return;
    const id = current.id;
    const selectedIds = pendingShareIds.slice();
    el('review-share-dialog').close();
    localReviewComments = localReviewComments.map(comment => selectedIds.includes(comment.id)
      ? { ...comment, state: 'sending' } : comment);
    renderLocalReviews();
    setReviewStatus(t('review.sendingDirect'), 'live');
    try {
      await api('/deliveries', {
        method: 'POST',
        body: JSON.stringify({ kind: 'review_share', document_id: id }),
      });
      pendingShareIds = [];
    } catch (error) {
      await refreshLocalReviews().catch(() => {});
      setReviewStatus(error.message, 'error');
    }
  }
