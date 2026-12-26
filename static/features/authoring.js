  const DOC_OPEN = '<papyrus-document>', DOC_CLOSE = '</papyrus-document>';
  const CHAT_PLACEHOLDER = t('chat.inputPlaceholder');
  const chatlog = el('chatlog'), chatinput = el('chatinput'), chatform = el('chatform');
  const chatFollow = PapyrusChatFollow.bind(chatlog, el('chat-follow-hint'));
  let helperEventsController = null;
  const helperSubscriptions = new Map();
  let helperOccupancy = [];
  // Issue #2380 / REQ-PAP-471 / DET-PAP-495: keep active and recently settled
  // background handoff progress cards visible across originating #chatlog reloads.
  const backgroundHandoffsByOrigin = new Map();
  function buildBackgroundHandoffCard(record) {
    const card = document.createElement('div');
    card.className = 'msg assistant';
    card.setAttribute('data-background-handoff-doc', record.targetId);
    card.style.display = 'flex';
    card.style.flexDirection = 'column';
    card.style.gap = 'var(--space-2)';
    card.style.alignItems = 'flex-start';
    if (record.status === 'working') {
      const label = record.step
        ? t('chat.backgroundWorkingStep', { title: record.title, step: record.step })
        : t('chat.backgroundWorking', { title: record.title });
      record.progressEl = Signal.progress({ document, variant: 'live', label });
      card.appendChild(record.progressEl);
    } else {
      record.progressEl = null;
      const statusSpan = document.createElement('span');
      statusSpan.setAttribute('data-background-handoff-status', record.status === 'done' ? 'done' : 'failed');
      statusSpan.textContent = record.status === 'done'
        ? t('chat.backgroundDone', { title: record.title })
        : t('chat.backgroundFailed', { title: record.title, message: record.error || t('chat.openDocumentRefused') });
      card.appendChild(statusSpan);
    }
    const openBtn = Signal.button({
      document,
      variant: 'secondary',
      text: t('chat.backgroundOpen'),
      onClick: () => {
        void openDoc(record.targetId).catch(error => status(error.message, true));
      },
    });
    card.appendChild(openBtn);
    record.cardEl = card;
    return card;
  }
  function renderBackgroundHandoffs(originDocId) {
    if (!originDocId || !current || current.id !== originDocId) return;
    if (activeConversationBinding().kind !== 'document') return;
    if (typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) return;
    if (typeof designWorkspaceOpen === 'function' && designWorkspaceOpen()) return;
    const records = backgroundHandoffsByOrigin.get(documentTurnKey(activeFingerprint, originDocId));
    if (!records || !records.length) return;
    for (const record of records) {
      if (!record.cardEl || !record.cardEl.isConnected || record.cardEl.parentElement !== chatlog) {
        chatlog.appendChild(buildBackgroundHandoffCard(record));
      }
    }
  }

  // ---- The composer as a rich text field (DD-102, DET-PAP-135) -------------
  //
  // #chatinput is a contenteditable element, not a textarea, because a mention
  // has to be one object: the caret steps over it, one Backspace removes all of
  // it, and a selection takes it whole or not at all. Those are the browser's
  // behaviours for a contenteditable="false" child — not a key handler's, which
  // would have to intercept typing, cutting, dragging and undo separately and
  // would leave a half-erased title behind wherever it missed one.
  //
  // Everything else in this file addresses the composer through `value`,
  // `selectionStart`, `setSelectionRange`, `setRangeText` and `disabled`, so
  // those are defined here over the element. Setting `value` writes plain/Markdown
  // text and therefore clears every mention — which is exactly what sending a
  // message and restoring one mean.
  const Mentions = window.PapyrusMentions;
  const COMPOSER_BLOCK_SET = new Set(['div', 'p', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'tr']);

  function composerValue() {
    return Mentions.composerText(chatinput);
  }

  function composerPlainValue() {
    return typeof Mentions.composerPlainText === 'function'
      ? Mentions.composerPlainText(chatinput)
      : Mentions.composerText(chatinput);
  }

  function setComposerValue(text) {
    // A programmatic write is not an edit: it replaces the message, and the
    // chat's sources outlive a turn (REQ-PAP-083).
    withoutMentionSync(() => {
      chatinput.replaceChildren();
      if (text) chatinput.appendChild(document.createTextNode(text));
    });
  }

  function snapshotComposerTree(root) {
    const out = [];
    for (const child of root.childNodes || []) {
      if (Mentions.isMention(child)) {
        out.push({ type: 'mention', sourceId: child.getAttribute('data-source-id'), text: child.textContent });
      } else if (typeof Mentions.isSkillCommand === 'function' && Mentions.isSkillCommand(child)) {
        out.push({ type: 'skill', skillName: child.getAttribute(Mentions.SKILL_ATTR), text: child.textContent });
      } else if (child.nodeType === 3) {
        out.push({ type: 'text', text: child.nodeValue });
      } else if (child.nodeType === 1) {
        const tag = String(child.tagName || '').toLowerCase();
        const entry = { type: 'el', tag, children: snapshotComposerTree(child) };
        if (tag === 'a') {
          const href = child.getAttribute('href') || '';
          if (/^(https?:|mailto:)/i.test(href)) entry.href = href;
        } else if (tag === 'ol') {
          const startAttr = child.getAttribute('start');
          if (startAttr) entry.start = startAttr;
        }
        out.push(entry);
      }
    }
    return out;
  }

  function restoreComposerTree(parent, nodes) {
    for (const item of nodes || []) {
      if (!item) continue;
      if (item.type === 'mention' && item.sourceId) {
        const chip = document.createElement('span');
        chip.className = 'mention';
        chip.contentEditable = 'false';
        chip.setAttribute('data-source-id', item.sourceId);
        chip.textContent = item.text || '';
        parent.appendChild(chip);
      } else if (item.type === 'skill' && item.skillName) {
        const chip = document.createElement('span');
        chip.className = Mentions.SKILL_CLASS || 'skill-command';
        chip.contentEditable = 'false';
        chip.setAttribute(Mentions.SKILL_ATTR || 'data-skill-name', item.skillName);
        chip.textContent = item.text || ('/' + item.skillName);
        parent.appendChild(chip);
      } else if (item.type === 'text') {
        parent.appendChild(document.createTextNode(item.text || ''));
      } else if (item.type === 'el' && item.tag) {
        const el = document.createElement(item.tag);
        if (item.tag === 'a' && item.href && /^(https?:|mailto:)/i.test(item.href)) {
          el.href = item.href;
          el.target = '_blank';
          el.rel = 'noopener noreferrer';
        } else if (item.tag === 'ol' && item.start) {
          el.setAttribute('start', item.start);
        }
        restoreComposerTree(el, item.children);
        parent.appendChild(el);
      }
    }
  }

  let composerRestoreCaret = null;
  chatinput.addEventListener('focus', () => {
    if (composerRestoreCaret === null) return;
    setComposerCaret(composerRestoreCaret); composerRestoreCaret = null;
  });
  function captureConversationView(owner = activeConversationBinding()) {
    const state = conversationState(owner);
    const parts = [];
    const walk = node => {
      for (const child of node.childNodes) {
        if (Mentions.isMention(child)) parts.push({ sourceId: child.getAttribute('data-source-id'), text: child.textContent });
        else if (typeof Mentions.isSkillCommand === 'function' && Mentions.isSkillCommand(child)) parts.push({ skillName: child.getAttribute(Mentions.SKILL_ATTR), text: child.textContent });
        else if (child.nodeType === 3) parts.push({ text: child.nodeValue });
        else if (child.nodeType === 1) {
          if (child.tagName === 'BR') parts.push({ text: '\n' });
          else { if (['DIV','P','LI','BLOCKQUOTE','PRE','H1','H2','H3','H4','H5','H6','TR'].includes(child.tagName) && parts.length && !parts.at(-1).text.endsWith('\n')) parts.push({ text: '\n' }); walk(child); }
        }
      }
    };
    walk(chatinput);
    const rich = typeof Mentions.hasRichFormatting === 'function' && Mentions.hasRichFormatting(chatinput);
    state.draft = {
      parts,
      caret: composerRestoreCaret ?? composerCaret(),
      ...(rich ? { richNodes: snapshotComposerTree(chatinput) } : {}),
    };
    state.follow = chatFollow.capture(); state.feedback = sourceDialogFeedback;
    return state;
  }
  function resetConversationProjection() {
    for (const session of documentTurns.values()) if (session.liveTurn) session.liveTurn.pending = null;
    if (typeof clearQuestionDock === 'function') clearQuestionDock();
    helperEventsController = null;
    helperOccupancy = []; helpersWorking = false; composePending = false; composeSteps = 0;
    hideReferencePicker(); hideSkillPicker(); hideModelLoadDialog();
    openAiRetryAction = null; composerRestoreCaret = null;
    const sources = el('source-dialog'); if (sources?.open) sources.close();
    nativePrepareApproved = false;
    updateChatComposer({ activity: { active: false, label: '' }, busy: false, modelPreparation: { visible: false, status: '', actionVisible: false, actionDisabled: false } });
  }
  function restoreConversationView(owner = activeConversationBinding()) {
    const state = conversationState(owner);
    withoutMentionSync(() => {
      chatinput.replaceChildren();
      if (owner.editable) {
        if (Array.isArray(state.draft?.richNodes)) {
          restoreComposerTree(chatinput, state.draft.richNodes);
        } else {
          for (const part of state.draft?.parts || []) {
            if (part.sourceId) {
              const chip = document.createElement('span'); chip.className = 'mention';
              chip.contentEditable = 'false'; chip.setAttribute('data-source-id', part.sourceId);
              chip.textContent = part.text; chatinput.appendChild(chip);
            } else if (part.skillName) {
              const chip = document.createElement('span'); chip.className = Mentions.SKILL_CLASS || 'skill-command';
              chip.contentEditable = 'false'; chip.setAttribute(Mentions.SKILL_ATTR || 'data-skill-name', part.skillName);
              chip.textContent = part.text || ('/' + part.skillName); chatinput.appendChild(chip);
            } else {
              chatinput.appendChild(document.createTextNode(part.text));
            }
          }
        }
      }
    });
    updateChatComposer({ draft: composerValue() });
    // Selection restoration must not steal focus from the switcher search.
    composerRestoreCaret = state.draft?.caret ?? null;
    if (document.activeElement === chatinput && composerRestoreCaret !== null) { setComposerCaret(composerRestoreCaret); composerRestoreCaret = null; }
    sourceDialogFeedback = state.feedback; renderSources();
    chatFollow.restore(state.follow, { newMessages: Boolean(state.turn) });
  }
  /** Caret offset within the visible plain text, for the `@` token rules. */
  function composerCaret() {
    const selection = window.getSelection();
    if (!selection || !selection.rangeCount || !chatinput.contains(selection.anchorNode)) {
      return composerPlainValue().length;
    }
    // This read runs concurrently with composer rewrites, so the selection can
    // be torn: an end container already detached from the rebuilt tree, or an
    // offset beyond a replaced node, makes setEnd throw. A caret is a position
    // and a position must always exist, so a torn read reports the same
    // caret-at-end fallback as a selection outside the composer — the rewrite
    // that tore it places the caret deliberately a moment later (DET-PAP-135).
    try {
      const upto = selection.getRangeAt(0).cloneRange();
      upto.selectNodeContents(chatinput);
      upto.setEnd(selection.getRangeAt(0).endContainer, selection.getRangeAt(0).endOffset);
      return (typeof Mentions.composerPlainText === 'function'
        ? Mentions.composerPlainText(upto.cloneContents())
        : Mentions.composerText(upto.cloneContents())).length;
    } catch (_) {
      return composerPlainValue().length;
    }
  }

  function composerPointForOffset(offset) {
    let remaining = Math.max(0, offset);
    let emitted = 0;
    let lastWasNewline = false;
    let prevEmptyBlock = false;
    let point = null;
    const walk = (parent) => {
      const kids = Array.from(parent.childNodes || []);
      const parentTag = String(parent.tagName || '').toLowerCase();
      for (let idx = 0; idx < kids.length; idx++) {
        if (point) return;
        const child = kids[idx];
        if (Mentions.isMention(child) || (typeof Mentions.isSkillCommand === 'function' && Mentions.isSkillCommand(child))) {
          const length = (child.textContent || '').length;
          if (remaining <= length) {
            point = remaining === 0 ? { mode: 'before', node: child } : { mode: 'after', node: child };
            return;
          }
          remaining -= length;
          emitted += length;
          lastWasNewline = length > 0 && (child.textContent || '').endsWith('\n');
          prevEmptyBlock = false;
        } else if (child.nodeType === 3) {
          const val = String(child.nodeValue || '').replace(/\r\n?|\u2028|\u2029/g, '\n');
          const length = val.length;
          if (remaining <= length) {
            point = { mode: 'text', node: child, offset: remaining };
            return;
          }
          remaining -= length;
          emitted += length;
          if (length > 0) {
            lastWasNewline = val.endsWith('\n');
            prevEmptyBlock = false;
          }
        } else if (child.nodeType === 1) {
          const tag = String(child.tagName || '').toLowerCase();
          if (tag === 'br') {
            const isTrailingSentinel = idx === kids.length - 1
              && COMPOSER_BLOCK_SET.has(parentTag)
              && emitted > 0;
            if (!isTrailingSentinel) {
              if (remaining <= 1) { point = { mode: 'after', node: child }; return; }
              remaining -= 1;
              emitted += 1;
              lastWasNewline = true;
            }
          } else if (tag === 'hr') {
            if (emitted > 0 && (!lastWasNewline || prevEmptyBlock)) {
              if (remaining === 0) { point = { mode: 'before', node: child }; return; }
              remaining -= 1;
              emitted += 1;
              lastWasNewline = true;
            }
            prevEmptyBlock = false;
          } else if (COMPOSER_BLOCK_SET.has(tag)) {
            if (emitted > 0 && (!lastWasNewline || prevEmptyBlock)) {
              if (remaining === 0) { point = { mode: 'before', node: child }; return; }
              remaining -= 1;
              emitted += 1;
              lastWasNewline = true;
            }
            const childKids = child.childNodes || [];
            if (childKids.length === 1 && childKids[0].nodeType === 1 && String(childKids[0].tagName || '').toLowerCase() === 'br') {
              if (remaining === 0) { point = { mode: 'inside-start', node: child }; return; }
              prevEmptyBlock = true;
            } else {
              prevEmptyBlock = false;
              walk(child);
            }
          } else {
            if ((tag === 'ul' || tag === 'ol' || tag === 'table') && emitted > 0 && (!lastWasNewline || prevEmptyBlock)) {
              if (remaining === 0) { point = { mode: 'before', node: child }; return; }
              remaining -= 1;
              emitted += 1;
              lastWasNewline = true;
            }
            prevEmptyBlock = false;
            walk(child);
          }
        }
      }
    };
    walk(chatinput);
    return point;
  }

  function setRangePoint(range, point, isStart) {
    const set = isStart ? 'setStart' : 'setEnd';
    const setBefore = isStart ? 'setStartBefore' : 'setEndBefore';
    const setAfter = isStart ? 'setStartAfter' : 'setEndAfter';
    if (!point) {
      range.selectNodeContents(chatinput);
      range.collapse(false);
      return false;
    }
    if (point.mode === 'text') range[set](point.node, point.offset);
    else if (point.mode === 'before') range[setBefore](point.node);
    else if (point.mode === 'after') range[setAfter](point.node);
    else if (point.mode === 'inside-start') range[set](point.node, 0);
    return true;
  }

  /** Place the caret at a visible-text offset, stepping over mentions. */
  function setComposerCaret(offset) {
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    const point = composerPointForOffset(offset);
    if (point) {
      setRangePoint(range, point, true);
      range.collapse(true);
    } else {
      range.selectNodeContents(chatinput);
      range.collapse(false);
    }
    selection.removeAllRanges();
    selection.addRange(range);
  }

  function rangeForPlainOffsets(start, end) {
    if (typeof document.createRange !== 'function') return null;
    const startPoint = composerPointForOffset(start);
    const endPoint = composerPointForOffset(end);
    if (!startPoint) return null;
    const range = document.createRange();
    setRangePoint(range, startPoint, true);
    if (endPoint) {
      setRangePoint(range, endPoint, false);
    } else {
      const tail = document.createRange();
      tail.selectNodeContents(chatinput);
      tail.collapse(false);
      range.setEnd(tail.endContainer, tail.endOffset);
    }
    return range;
  }

  Object.defineProperty(chatinput, 'value', {
    get: composerValue,
    set: setComposerValue,
    configurable: true,
  });
  Object.defineProperty(chatinput, 'selectionStart', {
    get: composerCaret,
    configurable: true,
  });
  Object.defineProperty(chatinput, 'selectionEnd', {
    get: composerCaret,
    configurable: true,
  });
  // The placeholder is an attribute rather than a native property, so it stays
  // the one `data-i18n-placeholder` hydrates, the one the CSS draws, and the
  // one every existing test locator finds.
  Object.defineProperty(chatinput, 'placeholder', {
    get: () => chatinput.getAttribute('placeholder') || '',
    set: value => chatinput.setAttribute('placeholder', value == null ? '' : value),
    configurable: true,
  });
  Object.defineProperty(chatinput, 'disabled', {
    get: () => chatinput.getAttribute('aria-disabled') === 'true',
    set: value => {
      chatinput.setAttribute('aria-disabled', value ? 'true' : 'false');
      chatinput.setAttribute('contenteditable', value ? 'false' : 'true');
      if (value) chatinput.removeAttribute('tabindex');
      else chatinput.setAttribute('tabindex', '0');
    },
    configurable: true,
  });
  chatinput.setSelectionRange = start => setComposerCaret(start);
  chatinput.setRangeText = (text, start, end) => {
    const range = rangeForPlainOffsets(start, end);
    if (range) {
      range.deleteContents();
      if (text) range.insertNode(document.createTextNode(text));
      setComposerCaret(start + text.length);
      return;
    }
    const currentText = composerPlainValue();
    setComposerValue(currentText.slice(0, start) + text + currentText.slice(end));
    setComposerCaret(start + text.length);
  };
  chatinput.disabled = true;

  // A mention and its source are two faces of one reference: removing either
  // removes the other. This half watches the composer, so however a pill left —
  // Backspace, cut, select-all — its source leaves with it.
  let mentionSyncDepth = 0;
  function withoutMentionSync(action) {
    mentionSyncDepth += 1;
    try {
      action();
    } finally {
      mentionSyncDepth -= 1;
      // A mutation observer is delivered on a microtask, so a flag alone is
      // already back down by the time the callback runs. Draining the queue is
      // what actually makes a programmatic write invisible to it — and the
      // counter is what keeps a nested clear from draining half of one.
      if (mentionSyncDepth === 0) mentionObserver.takeRecords();
    }
  }
  const mentionObserver = new MutationObserver(records => {
    if (mentionSyncDepth > 0 || !current) return;
    const present = new Set(Mentions.mentionedSources(chatinput));
    const gone = new Set();
    for (const record of records) {
      for (const node of record.removedNodes) {
        if (Mentions.isMention(node)) gone.add(node.getAttribute(Mentions.SOURCE_ATTR));
        else if (node.nodeType === 1) {
          for (const id of Mentions.mentionedSources(node)) gone.add(id);
        }
      }
    }
    const elsewhere = typeof richAllReferencedSources === 'function' ? richAllReferencedSources() : new Set();
    for (const id of gone) {
      if (!present.has(id) && !elsewhere.has(id) && chatSources.some(source => source.id === id)) {
        removeSource(id).catch(err => setSourceMessage(err.message));
      }
    }
  });
  mentionObserver.observe(chatinput, { childList: true, subtree: true });

  /** The other half: a source removed from the list takes its pill with it. */
  function removeMentionOf(sourceId) {
    if (typeof richRemoveMentionEverywhere === 'function') {
      richRemoveMentionEverywhere(sourceId);
      return;
    }
    withoutMentionSync(() => {
      chatinput.querySelectorAll('.' + Mentions.MENTION_CLASS).forEach(pill => {
        if (pill.getAttribute(Mentions.SOURCE_ATTR) === sourceId) pill.remove();
      });
    });
  }

  // REQ-PAP-228 / UT-PAP-472: Signal owns the seven-line bound and scrolling.
  let streaming = false;
  let turnActivityLabel = '';
  let contentTurnSession = null;
  let activeQuestionDock = null;
  function clearQuestionDock() {
    if (activeQuestionDock?.controller?.destroy) activeQuestionDock.controller.destroy();
    activeQuestionDock = null;
    if (typeof chatQuestionDockEl !== 'undefined' && chatQuestionDockEl) {
      chatQuestionDockEl.replaceChildren();
      chatQuestionDockEl.hidden = true;
    }
  }
  function questionSummaryMsg(exchange, before) {
    if (!exchange || typeof PapyrusChatQuestions === 'undefined') return null;
    const summary = PapyrusChatQuestions.renderSummary(
      PapyrusChatQuestions.projectSummary(exchange, { t }),
      { document, Signal, t },
    );
    if (before && before.parentNode === chatlog) chatlog.insertBefore(summary, before);
    else chatlog.appendChild(summary);
    chatFollow.stick();
    return summary;
  }
  function syncQuestionDock() {
    if (typeof chatQuestionDockEl === 'undefined' || !chatQuestionDockEl || typeof PapyrusChatQuestions === 'undefined') return;
    const contentActive = Boolean(contentTurnSession && contentTurnSession.contentOwner?.ownsView());
    const session = contentActive ? contentTurnSession : selectedDocumentTurn();
    const pq = session?.pendingQuestion || null;
    if (!pq) { clearQuestionDock(); return; }
    if (activeQuestionDock && activeQuestionDock.requestId === pq.requestId) {
      chatQuestionDockEl.hidden = false;
      activeQuestionDock.controller?.setSubmitting?.(Boolean(pq.submitting));
      activeQuestionDock.controller?.setError?.(pq.error || null);
      return;
    }
    clearQuestionDock();
    const model = PapyrusChatQuestions.projectPrompt({ request_id: pq.requestId, questions: pq.questions }, { t });
    const submitPayload = async payload => {
      pq.submitting = true; pq.error = null;
      controller.setError(null); controller.setSubmitting(true);
      try {
        await api(pq.apiBase + '/user-questions/' + encodeURIComponent(pq.requestId), {
          method: 'POST', body: JSON.stringify(payload),
        });
      } catch (err) {
        pq.submitting = false;
        pq.error = (err && err.message) || t('chat.questions.submitFailed');
        if (activeQuestionDock?.requestId === pq.requestId) {
          controller.setSubmitting(false);
          controller.setError(pq.error);
        }
      }
    };
    const controller = PapyrusChatQuestions.renderPrompt(model, {
      document, Signal, t,
      initialDraft: pq.draft || null,
      onDraftChange: draft => { pq.draft = draft; },
      onSubmit: answers => submitPayload({ action: 'submit', answers }),
      onSkipAll: () => submitPayload({ action: 'skip_all', answers: [] }),
    });
    activeQuestionDock = { requestId: pq.requestId, controller };
    chatQuestionDockEl.appendChild(controller.element);
    chatQuestionDockEl.hidden = false;
    if (pq.submitting) controller.setSubmitting(true);
    if (pq.error) controller.setError(pq.error);
    chatFollow.stick();
  }
  function selectedDocumentTurn() {
    return activeConversationBinding().kind==='document' && current ? documentTurn(current.id) : null;
  }
  function selectedTurnActive() {
    if (selectedDocumentTurn()) return true;
    return Boolean(contentTurnSession && contentTurnSession.contentOwner?.ownsView());
  }
  function selectedComposerBusy() {
    return selectedTurnActive() || (!selectedTurnActive() && helpersWorking);
  }
  function reconcileTurnComposer() {
    const session = selectedDocumentTurn();
    const contentActive = Boolean(contentTurnSession && contentTurnSession.contentOwner?.ownsView());
    streaming = Boolean(documentTurns.size || contentTurnSession);
    workspaceTurnDocumentId = session ? session.documentId : null;
    turnActivityLabel = session ? session.activityLabel : contentActive ? contentTurnSession.activityLabel : '';
    currentAbort = session ? session.controller : contentActive ? contentTurnSession.controller : null;
    liveTurn = session ? session.liveTurn : contentActive ? contentTurnSession.liveTurn : null;
    const active = selectedTurnActive();
    updateChat({ locked: active || Boolean(documentPresentationPending) });
    // REQ-PAP-120 (issue #1420): the header lock follows the shown document's
    // own turn, so switching to an idle document unlocks it and back locks it.
    if (typeof headerModel !== 'undefined' && headerModel.locked !== active) {
      if (active) lockHeader();
      else unlockHeader();
    }
    const activity = active
      ? { active: Boolean(turnActivityLabel), label: turnActivityLabel }
      : !active && helpersWorking ? chatComposerData.activity
      : { active: false, label: '' };
    updateChatComposer({
      busy: selectedComposerBusy(),
      // REQ-PAP-333 / UT-PAP-593: the selected Styles lifecycle shares Send admission; Stop retains the canonical busy exception.
      submissionBlocked: Boolean(active || !selectedModelIsAvailable() || (typeof designWorkspaceOpen==='function' && designWorkspaceOpen() && typeof designMutationBusy==='function' && designMutationBusy())),
      activity,
    });
    if (typeof syncQuestionDock === 'function') syncQuestionDock();
  }
  let currentAbort = null; // AbortController for the in-flight turn (Stop, REQ-PAP-047)
  let openAiRetryAction = null;
  // REQ-PAP-402 / DET-PAP-404 (issue #1597): Try again and Continue belong to
  // the latest turn only; any turn that starts takes them away.
  function clearTurnActions() {
    for (const node of chatlog.querySelectorAll('[data-turn-action]')) node.remove();
  }
  function showTurnActions(message, actions, context = {}) {
    if (!message || !message.isConnected) return;
    for (const action of actions) {
      const button = Signal.button({
        document,
        variant: 'quiet',
        text: t(action.kind === 'try_again' ? 'chat.tryAgain' : 'chat.continue'),
        attributes: { 'data-turn-action': action.kind },
        onClick: () => {
          if (action.kind === 'continue_plan') {
            // REQ-PAP-423 / DET-PAP-428 rule 5: the plan resumes on the server.
            sendChat(t('chat.plan.continueMessage'), null, null, null, null, null,
              context.contentOwner || null, null, null, { continuePlan: true });
          } else if (action.kind === 'try_again') {
            sendChat(action.instruction, context.commentTarget || null, context.skill || null, null, null, null,
              context.contentOwner || null, null, null, { replacesFailure: action.replaces });
          } else {
            sendChat(t('chat.continueInstruction', { request: action.request }), null, null, null, null, null,
              context.contentOwner || null);
          }
        },
      });
      message.appendChild(button);
    }
  }
  function invalidateOpenAiRetry() {
    if (!openAiRetryAction) return;
    openAiRetryAction.ticket.invalidate();
    openAiRetryAction.button.remove();
    if (openAiRetryAction.state) openAiRetryAction.state.retry = null;
    openAiRetryAction = null;
  }
  function installParallelTranslationRetry(binding, run) {
    const view = parallelPassageBinding();
    if (binding.identityId !== view.identityId || binding.documentId !== view.documentId || binding.presentation !== view.presentation) return;
    invalidateOpenAiRetry();
    const state = conversationState();
    let valid = true;
    const ticket = { invalidate() { valid = false; } };
    state.retry = { ticket, key: 'parallelPassages.retry', run() {
      const latest = parallelPassageBinding();
      if (latest.identityId !== binding.identityId || latest.documentId !== binding.documentId || latest.presentation !== binding.presentation) {
        valid = false; return;
      }
      state.retry = null;
      if (openAiRetryAction?.ticket === ticket) openAiRetryAction = null;
      if (!valid) {
        status(t('parallelPassages.stale'), true); return;
      }
      valid = false;
      void run();
    } };
    renderConversationTurn(state, null);
  }
  const modelLoadDialog = replaceApprovedDialog('model-load-dialog', 'Preparing', {
    titleId: 'model-load-title',
    closeLabel: t('action.close'),
    title: t('load.title'),
    cardTitle: t('load.title'),
    supporting: t('load.preparingGeneric'),
    supportingId: 'model-load-name',
    stage: t('load.stageDefault'),
    downloaded: t('load.downloadedUnknown'),
    remaining: t('load.remainingUnknown'),
    storage: t('load.cacheLine', { path: t('load.unknown'), size: t('load.unknownSize') }),
    memory: t('load.memoryUnknown'),
    fieldIds: {
      stage: 'model-load-stage',
      downloaded: 'model-load-downloaded',
      remaining: 'model-load-remaining',
      storage: 'model-load-storage',
      memory: 'model-load-memory',
      elapsed: 'model-load-elapsed',
    },
    copy: {
      eyebrow: t('load.eyebrow'),
      title: t('load.title'),
      cardTitle: t('load.title'),
      supporting: t('load.durationNote'),
      stage: t('load.now'),
      stageDefault: t('load.stageDefault'),
      downloaded: t('load.downloaded'),
      remaining: t('load.remaining'),
      storage: t('load.storage'),
      memory: t('load.memory'),
      memoryUnknown: t('load.memoryUnknown'),
      elapsed: t('load.elapsed'),
      stop: t('action.stop'),
      failedAction: t('action.close'),
    },
  }, dialog => {
    dialog.querySelector('[data-dialog-action="stop"]').id = 'model-load-stop';
  });
  let modelLoadStarted = 0, modelLoadTimer = null;
  // Live turn presentation that a model change can abandon (REQ-PAP-237).
  let liveTurn = null;

  function hideModelLoadDialog() {
    if (modelLoadTimer) clearInterval(modelLoadTimer);
    modelLoadTimer = null;
    if (modelLoadDialog && modelLoadDialog.open) modelLoadDialog.close();
  }

  function showModelLoadDialog(modelName) {
    if (!modelLoadDialog) return;
    el('model-load-name').textContent = t('load.preparingModel', { model: modelName || t('load.selectedLocalModel') });
    const selected = availableModels.find(model => model.id === currentModel);
    const size = selected && Number.isFinite(selected.download_bytes)
      ? formatFileSize(selected.download_bytes) : t('load.unknown');
    const path = (selected && selected.cache_path) || t('load.unknown');
    // Issue #348: a model already stored on this Mac is opened, not
    // downloaded; only a missing or incomplete one names a download size.
    const resident = Boolean(selected && selected.ready === true);
    el('model-load-stage').textContent = resident ? t('load.stageResident') : t('load.stageDefault');
    el('model-load-storage').textContent = resident
      ? t('load.cacheLineResident', { path })
      : t('load.cacheLine', { path, size });
    el('model-load-memory').textContent = (selected && selected.hardware_guidance) || t('load.memoryUnknown');
    modelLoadStarted = Date.now();
    const remainingLabel = seconds => {
      if (!Number.isFinite(seconds) || seconds < 0) return t('load.remainingUnknown');
      if (seconds < 60) return t('load.remainingLessThanMinute');
      if (seconds < 90) return t('load.remainingAboutMinute');
      if (seconds < 3600) return t('load.remainingAboutMinutes', { minutes: Math.round(seconds / 60) });
      if (seconds < 5400) return t('load.remainingAboutHour');
      return t('load.remainingAboutHours', { hours: Math.round(seconds / 3600) });
    };
    const updateElapsed = () => {
      const seconds = Math.max(0, Math.floor((Date.now() - modelLoadStarted) / 1000));
      el('model-load-elapsed').textContent = Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
      const live = availableModels.find(model => model.id === currentModel);
      const downloaded = el('model-load-downloaded');
      const remaining = el('model-load-remaining');
      if (downloaded) {
        if (live && Number.isFinite(live.downloaded_bytes) && Number.isFinite(live.download_bytes)) {
          downloaded.textContent = t('load.downloadedOf', {
            done: formatFileSize(live.downloaded_bytes),
            total: formatFileSize(live.download_bytes),
          });
        } else {
          downloaded.textContent = t('load.downloadedUnknown');
        }
      }
      if (remaining) {
        remaining.textContent = live && Number.isFinite(live.remaining_seconds)
          ? remainingLabel(live.remaining_seconds)
          : t('load.remainingUnknown');
      }
    };
    updateElapsed();
    if (modelLoadTimer) clearInterval(modelLoadTimer);
    modelLoadTimer = setInterval(updateElapsed, 1000);
    if (!modelLoadDialog.open) modelLoadDialog.showModal();
  }

  // CONFORMANCE: REQ-PAP-063 / IT-PAP-025
  // COUNTEREXAMPLE: assigning only `onclick` leaves the shared controller's
  // deferred Stop action disabled, so visible preparation cannot be dismissed.
  window.PapyrusDialogControllers.configure(modelLoadDialog, {
    stop() {
      if (currentAbort) currentAbort.abort();
      hideModelLoadDialog();
    },
  });

  // Friendly, human-readable label for a tool the assistant is running, so the
  // dialog communicates what it is doing (REQ-PAP-047) rather than raw tool ids.
  function toolLabel(name) {
    // Plain-language progress copy lives in the message catalog under `tool.<name>`
    // (DET-PAP-076). MCP tools are dynamic and their namespaces are internal,
    // so they receive one generic integration action. Unknown/absent names
    // likewise stay behind a human-readable boundary: never paint an identifier.
    if (typeof name === 'string' && name.startsWith('mcp__')) return t('tool.mcp');
    const key = typeof name === 'string' && name ? 'tool.' + name : '';
    return key && has(key) ? t(key) : t('tool.unknown');
  }

  function postHelperOccupancy() {
    const target = canvasEl.contentWindow;
    if (!target) return;
    target.postMessage({ type: 'papyrus-helper-occupancy', jobs: helperOccupancy }, '*');
  }

  let helpersWorking = false;
  let composePending = false;
  let composeSteps = 0;

  function workStillGoing() {
    return composePending || helperJobsStillWorking();
  }

  // REQ-PAP-228 / DET-PAP-268: activity is public composer data. No authoring
  // path may discover or mutate the component's private progress descendants.
  function setComposerActivity(label) {
    const text = label == null ? '' : String(label);
    const session = selectedDocumentTurn() || contentTurnSession;
    if (session) {
      session.activityLabel = text;
      if (session !== selectedDocumentTurn() && session !== contentTurnSession) return;
      turnActivityLabel = text;
    }
    updateChatComposer({ activity: { active: Boolean(text), label: text } });
  }

  function setHelpersWorking(on) {
    helpersWorking = !!on;
    updateChatComposer({ busy: selectedComposerBusy(), disabled: false });
    if (helpersWorking) {
      if (composePending && composeSteps === 0) {
        // DET-PAP-016 4a3 (issue #1662): a turn waiting on its research names
        // the writing on every surface itself; only a detached compose paints
        // the composer here.
        const turn = researchTurn();
        if (turn?.researchWaiting?.()) turn.showResearchActivity();
        else setComposerActivity(t('chatflow.puttingTogether'));
      }
      return;
    }
    if (selectedTurnActive()) return;
    setChatEnabled(true);
    setComposerActivity(null);
  }

  function helperJobLabel(ev, row) {
    const incoming = (ev && ev.title) ? String(ev.title).trim() : '';
    if (incoming) {
      if (row) row.setAttribute('data-helper-title', incoming);
      return incoming;
    }
    const kept = row && row.getAttribute('data-helper-title');
    if (kept) return kept;
    return 'a task';
  }

  function helperJobStatus(ev) {
    const reasons = Array.isArray(ev.because) ? ev.because.filter(Boolean).join('; ') : '';
    if (ev.type === 'completed') return 'finished';
    if (ev.type === 'stopped') return 'stopped';
    if (ev.type === 'expired') return "couldn't finish" + (ev.error ? ': ' + String(ev.error) : '');
    if (ev.type === 'proposed') return reasons ? 'needs a look: ' + reasons : 'needs a look';
    return 'working';
  }

  function helperJobsStillWorking() {
    return [...chatlog.querySelectorAll('[data-helper-job]')].some((row) => {
      return / — working$/.test(row.textContent || '');
    });
  }

  function helperJobRow(ev) {
    if (!ev || ev.type === 'consent_required' || !ev.job_id) return;
    let row = chatlog.querySelector('[data-helper-job="' + ev.job_id + '"]');
    if (!row) {
      row = document.createElement('div');
      row.className = 'msg assistant';
      row.setAttribute('data-helper-job', ev.job_id);
      if (ev.started_at) timeMarkers(ev.started_at);
      chatlog.appendChild(row);
    }
    row.textContent = helperJobLabel(ev, row) + ' — ' + helperJobStatus(ev);
    // REQ-PAP-047 / DET-PAP-016 4a3 (issue #1662): the row's state, so the
    // waiting turn can name how far its research got.
    row.setAttribute('data-helper-state', ['completed', 'stopped', 'expired', 'proposed'].includes(ev.type) ? 'settled' : 'working');
    chatFollow.stick();
    setHelpersWorking(workStillGoing());
    researchTurn()?.showResearchActivity?.();
  }

  function researchTurn() {
    const session = selectedDocumentTurn();
    if (session) return session;
    return contentTurnSession && contentTurnSession.contentOwner?.ownsView() ? contentTurnSession : null;
  }

  async function stopActiveHelpers(contentOwner = activeConversationBinding()) {
    if (!current && !contentOwner) return;
    const documentId = contentOwner ? contentOwner.id : current.id, identity = activeFingerprint, turn = liveTurn;
    const presentation = documentPresentation;
    await fetch('/api' + (contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/helper-jobs/stop-all', {
      method: 'POST',
      headers: { Authorization: 'Bearer ' + token },
    }).catch(() => {});
    // REQ-PAP-240: an already terminal server turn need not emit another event.
    // Reconcile Stop without letting its delayed reply affect a newer view/turn.
    if ((contentOwner ? contentOwner.ownsView() : current && current.id === documentId) && activeFingerprint === identity
        && liveTurn === turn && (contentOwner || documentPresentationIsCurrent(presentation))) {
      await restoreHelperJobs(contentOwner);
    }
  }

  async function restoreHelperJobs(contentOwner = null) {
    if (!current && !contentOwner) return;
    const documentId = contentOwner ? contentOwner.id : current.id, identity = activeFingerprint, turn = liveTurn;
    const presentation = documentPresentation;
    const ownsView = () => (contentOwner ? contentOwner.ownsView() : current && current.id === documentId) && activeFingerprint === identity
      && liveTurn === turn && (contentOwner || documentPresentationIsCurrent(presentation));
    try {
      const data = await api((contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/helper-jobs');
      if (!ownsView()) return;
      for (const job of data.jobs || []) {
        helperJobRow({
          type: job.status,
          job_id: job.job_id,
          helper: job.helper,
          title: job.title,
          anchors: job.anchors,
          error: job.error,
          report_available: job.report_available,
          because: job.because,
          reasons: job.reasons,
        });
      }
      helperOccupancy = (data.jobs || []).filter(job => ['running', 'queued'].includes(job.status)).map(job => ({ name: job.helper, anchors: job.anchors, job_id: job.job_id }));
      composePending = !!data.composing;
    } catch (_) { /* restore is best-effort */ }
    if (ownsView()) setHelpersWorking(workStillGoing());
  }

  async function startHelperEvents(documentId = activeConversationBinding().id, contentOwner = null) {
    if (!documentId || (contentOwner ? !contentOwner.ownsView() : activeConversationBinding().kind !== 'document' || current?.id !== documentId)) return;
    const identity = activeFingerprint;
    const viewOwner=contentOwner||activeConversationBinding();
    const subscriptionKey = DocumentWorkspace.conversationKey(identity, viewOwner.kind, documentId);
    helperSubscriptions.get(subscriptionKey)?.abort();
    const controller = new AbortController();
    helperSubscriptions.set(subscriptionKey, controller);
    helperEventsController = controller;
    try {
      const res = await fetch('/api' + (contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/helper-events', {
        headers: { Authorization: 'Bearer ' + token },
        signal: controller.signal,
      });
      if (controller !== helperSubscriptions.get(subscriptionKey) || identity !== activeFingerprint) return;
      if (!res.ok || !res.body) return;
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = '';
      while (true) {
        const { value, done } = await reader.read();
        if (controller !== helperSubscriptions.get(subscriptionKey) || identity !== activeFingerprint) return;
        if (done) break;
        buf += decoder.decode(value, { stream: true });
        const lines = buf.split('\n');
        buf = lines.pop();
        for (const line of lines) {
          if (!line.trim()) continue;
          let ev;
          try { ev = JSON.parse(line); } catch (_) { continue; }
          // DET-PAP-281: inactive helpers may announce their own completion,
          // but cannot project body, reply, version or occupancy into another view.
          if (!viewOwner.ownsView() || (!contentOwner && viewOwner.id!==documentId)) {
            if (ev.type === 'composed') updateWorkspaceEntry(documentId, { activity: 'completed' });
            else if (['failed', 'error', 'expired'].includes(ev.type)) updateWorkspaceEntry(documentId, { activity: 'attention' });
            continue;
          }
          if (Array.isArray(ev.jobs) || ev.type === 'started' || ev.type === 'running') {
            if (ev.helper && ev.anchors) {
              helperOccupancy = helperOccupancy.filter((job) => job.job_id !== ev.job_id);
              helperOccupancy.push({ name: ev.helper, anchors: ev.anchors, job_id: ev.job_id });
              if (!contentOwner) postHelperOccupancy();
            }
          }
          if (ev.type === 'stopped' || ev.type === 'completed' || ev.type === 'expired' || ev.type === 'proposed') {
            helperOccupancy = helperOccupancy.filter((job) => job.job_id !== ev.job_id);
            if (!contentOwner) postHelperOccupancy();
          }
          if (ev.type === 'composing') {
            composePending = true;
            composeSteps = 0;
            setHelpersWorking(true);
            continue;
          }
          if (ev.type === 'canvas_inspect_required') {
            requestInspection(ev);
            continue;
          }
          if (ev.type === 'canvas_screenshot_required') {
            requestScreenshot(ev);
            continue;
          }
          if (ev.type === 'source_consent_required') {
            const decision = await requestSymlinkConsent(ev);
            await api((contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/source-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
            continue;
          }
          if (ev.type === 'file_upload_consent_required') {
            const decision = await requestFileUploadConsent(ev);
            await api((contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/model-upload-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
            continue;
          }
          if (ev.type === 'website_consent_required') {
            const approved = await appConfirm(t('website.consentDetail', { model: ev.model_label || ev.provider }), t('website.allowChat'), t('consent.deny'), 'primary', false, t('website.consentTitle'));
            await api((contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/website-browser-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision: approved ? 'chat' : 'deny' }) });
            continue;
          }
          if (ev.type === 'illustration_cloud_consent_required') {
            const decision = await requestIllustrationCloudConsent(ev);
            await api((contentOwner ? contentOwner.apiBase : '/documents/' + documentId) + '/illustration-consent/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
            continue;
          }
          if (ev.type === 'illustration_progress') {
            setComposerActivity(illustrationProgressLabel(ev) || (composePending ? t('chatflow.generating') : null));
            continue;
          }
          if (ev.type === 'website_browser_request') {
            if (!postNativeWebsiteBrowser({ type: 'request', request: ev.request })) {
              console.warn('[papyrus] helper website browser request has no native host');
            }
            continue;
          }
          if (ev.type === 'tool' && composePending && !researchTurn()?.researchWaiting?.() && ev.name !== 'submit_report') {
            composeSteps += 1;
            setComposerActivity(t('chatflow.toolStep', {
              activity: toolLabel(ev.name),
              step: composeSteps,
            }));
            continue;
          }
          if (ev.type === 'composed') {
            if (contentOwner) { await contentOwner.refresh(); composePending=false; setHelpersWorking(workStillGoing()); continue; }
            // DET-PAP-227: composed is a finished write. A streaming paint
            // leaves data-papyrus-streaming, which suspends comments.
            composePending = false;
            if (ev.reply) {
              const note = document.createElement('div');
              note.className = 'msg assistant md';
              note.replaceChildren(PapyrusMarkdown.renderMarkdown(document, ev.reply));
              chatlog.appendChild(note);
              chatFollow.stick();
            }
            const usageNote = usageMsg(ev.usage);
            if (usageNote) {
              chatlog.appendChild(usageNote);
              chatFollow.stick();
            }
            if (ev.body_html) {
              if (ev.body_html !== currentBody) markDocumentModified(ev.body_html);
              currentBody = ev.body_html;
              renderCanvas(false);
              refreshSelfStyled();
            }
            if (ev.etag) versionTokens.set(documentId, ev.etag);
            setHelpersWorking(workStillGoing());
            continue;
          }
          if (ev.type === 'expired' && !ev.job_id) {
            composePending = false;
            if (ev.body_html) {
              if (ev.body_html !== currentBody) markDocumentModified(ev.body_html);
              currentBody = ev.body_html;
            }
            renderCanvas(false);
            refreshSelfStyled();
            if (ev.error) {
              const note = document.createElement('div');
              note.className = 'msg assistant md';
              note.replaceChildren(PapyrusMarkdown.renderMarkdown(document, String(ev.error)));
              chatlog.appendChild(note);
              chatFollow.stick();
            }
            const usageNote = usageMsg(ev.usage);
            if (usageNote) {
              chatlog.appendChild(usageNote);
              chatFollow.stick();
            }
            if (ev.etag) versionTokens.set(documentId, ev.etag);
            setHelpersWorking(workStillGoing());
            continue;
          }
          if (ev.type === 'canvas' && ev.body_html) {
            if (ev.body_html !== currentBody) markDocumentModified(ev.body_html);
            currentBody = ev.body_html;
            renderCanvas(true);
            refreshSelfStyled();
          }
          helperJobRow(ev);
        }
      }
    } catch (error) {
      // Retiring this reader is normal terminal cleanup, not a UI failure.
      if (!controller.signal.aborted) throw error;
    } finally {
      if (helperSubscriptions.get(subscriptionKey) === controller) helperSubscriptions.delete(subscriptionKey);
    }
  }

  // Time orientation (DET-PAP-016 behavior 0): day dividers + floored hour
  // hints, inserted as the rendering crosses a day/hour boundary.
  let lastMsgDay = null, lastMsgHour = null;
  // REQ-PAP-068: received artifacts are read-only views. Clear only the
  // rendered conversation; the authored document's persisted history remains
  // in its package and openDoc/loadHistory restores it when revisited.
  function showReceivedDocumentNotice() {
    chatlog.replaceChildren();
    lastMsgDay = null;
    lastMsgHour = null;
    chatinput.value = '';
    chatinput.placeholder = t('chatflow.receivedPlaceholder');

    const note = Signal.card({
      title: t('chatflow.receivedTitle'),
      supporting: t('chatflow.receivedExplanation'),
      surface: 'info',
      attributes: { role: 'note' },
    });
    chatlog.appendChild(note);
  }
  function timeMarkers(ts) {
    const d = ts ? new Date(ts) : new Date();
    if (isNaN(d)) return;
    const dayKey = d.getFullYear() + '-' + d.getMonth() + '-' + d.getDate();
    if (dayKey !== lastMsgDay) {
      const day = document.createElement('div');
      day.className = 'chat-day';
      const opts = { weekday: 'short', day: 'numeric', month: 'long' };
      if (d.getFullYear() !== new Date().getFullYear()) opts.year = 'numeric';
      day.textContent = new Intl.DateTimeFormat(localeStore.get(), opts).format(d);
      chatlog.appendChild(day);
      lastMsgDay = dayKey;
      lastMsgHour = null;
    }
    const hour = d.getHours();
    if (hour !== lastMsgHour) {
      const h = document.createElement('div');
      h.className = 'chat-hour';
      h.textContent = String(hour).padStart(2, '0') + ':00'; // floored — a hint, not a timestamp
      chatlog.appendChild(h);
      lastMsgHour = hour;
    }
  }
  function commentReferenceFocus(anchor) {
    if (!anchor) return false;
    const frame = typeof canvasEl !== 'undefined' && canvasEl;
    if (frame && frame.contentWindow && activeConversationBinding().kind === 'document') {
      frame.contentWindow.postMessage({ type: 'papyrus-comment-focus', anchor }, '*');
      return true;
    }
    return false;
  }

  function renderUserMessageNodes(text, refs) {
    const nodes = [];
    const ref = refs && refs.comment_reference;
    if (ref && (ref.quote || ref.style_label || ref.destination)) {
      const metaParts = [];
      if (ref.style_label) metaParts.push(ref.style_label);
      if (ref.destination === 'all') metaParts.push(t('designWorkspace.forAllStyles'));
      else if (ref.destination === 'preview') metaParts.push(t('designWorkspace.onlyForThisStyle'));
      const canFocus = Boolean(ref.anchor && activeConversationBinding().kind === 'document' && typeof canvasEl !== 'undefined' && canvasEl?.contentWindow);
      nodes.push(Signal.commentReference({
        document,
        quote: ref.quote || ref.style_label || '',
        meta: metaParts.join(' · '),
        label: ref.quote ? t('chat.commentReferenceLabel', { quote: ref.quote }) : t('chat.commentReferenceFallback'),
        onClick: canFocus ? () => { commentReferenceFocus(ref.anchor); } : undefined,
        attributes: ref.anchor ? { 'data-comment-anchor': ref.anchor } : undefined,
      }));
    }
    const mentions = Array.isArray(refs?.mentions) ? refs.mentions : [];
    const turnSkills = Array.isArray(refs?.skills) ? refs.skills : [];
    if (!mentions.length && !turnSkills.length) {
      nodes.push(PapyrusMarkdown.renderMarkdown(document, text));
      return nodes;
    }
    const body = document.createElement('div');
    body.className = 'msg-user-body';
    const segments = Mentions.splitInlineTokens(text, mentions, turnSkills);
    for (const seg of segments) {
      if (seg.type === 'mention') {
        const m = seg.mention;
        const canOpenDoc = m && m.kind === 'library_document' && m.document_id && typeof openDoc === 'function';
        const canOpenFolder = m && m.kind === 'library_folder' && m.folder_id && typeof openLibraryFolder === 'function';
        const pill = canOpenDoc
          ? Signal.button({
              document,
              baseClass: false,
              className: 'msg-mention',
              text: seg.label,
              attributes: {
                ...(m.source_id ? { 'data-source-id': m.source_id } : {}),
                'data-document-id': m.document_id,
              },
              onClick: () => { void openDoc(m.document_id); },
            })
          : canOpenFolder
            ? Signal.button({
                document,
                baseClass: false,
                className: 'msg-mention',
                text: seg.label,
                attributes: {
                  ...(m.source_id ? { 'data-source-id': m.source_id } : {}),
                  'data-folder-id': m.folder_id,
                },
                onClick: () => { void openLibraryFolder(m.folder_id); },
              })
            : Signal.node('span', {
                document,
                className: 'msg-mention',
                text: seg.label,
                attributes: m && m.source_id ? { 'data-source-id': m.source_id } : undefined,
              });
        body.appendChild(pill);
      } else if (seg.type === 'skill') {
        const pill = document.createElement('span');
        pill.className = 'msg-skill';
        pill.setAttribute('data-skill-name', seg.name);
        pill.textContent = seg.label;
        body.appendChild(pill);
      } else if (seg.text) {
        const parts = seg.text.split('\n');
        parts.forEach((part, idx) => {
          if (idx > 0) body.appendChild(document.createElement('br'));
          if (part) body.appendChild(document.createTextNode(part));
        });
      }
    }
    nodes.push(body);
    return nodes;
  }

  // Assistant and user messages are Markdown/HTML (rendered by the injection-safe
  // renderer in markdown.js — see its header for the security rationale).
  function setMsgText(div, role, text, refs = null) {
    div.dataset.rawText = text;
    if (role === 'user') {
      div.classList.add('md');
      div.replaceChildren(...renderUserMessageNodes(text, refs));
    } else if (role === 'assistant') {
      div.classList.add('md');
      const options = typeof libraryMarkdownOptions === 'function'
        ? libraryMarkdownOptions(div, text) : undefined;
      div.replaceChildren(PapyrusMarkdown.renderMarkdown(document, text, options));
    } else {
      div.textContent = text;
    }
  }

  function chatMsg(role, text, pending, ts, refs = null) {
    if (!pending) timeMarkers(ts);
    const div = document.createElement('div');
    div.className = 'msg ' + role + (pending ? ' pending' : '');
    setMsgText(div, role, text, refs);
    chatlog.appendChild(div);
    chatFollow.stick();
    return div;
  }

  function sourceAccessMsg(access, before, addMarkers = true) {
    const accessKey = access.id || JSON.stringify(access);
    if ([...chatlog.querySelectorAll('[data-source-access]')].some(node => node.dataset.sourceAccess === accessKey)) return;
    if (addMarkers) timeMarkers(access.timestamp);
    const view = projectSourceAccess(access, t);
    const record = document.createElement('div');
    record.className = view.className;
    record.dataset.sourceAccess = accessKey;
    record.setAttribute('role', 'note');
    const head = document.createElement('div');
    head.className = 'source-access-head';
    const label = document.createElement('strong');
    label.textContent = view.label;
    const badgeVariant = view.badgeClass.match(/badge--(outline|info|live|caution|success|error)/)?.[1] || 'outline';
    const badge = Signal.badge({ text: view.badgeText, variant: badgeVariant });
    head.append(label, badge);
    const path = document.createElement('code');
    path.textContent = view.path;
    const detail = document.createElement('span');
    detail.textContent = view.detail;
    record.append(head, path);
    if (detail.textContent) record.append(detail);
    if (before && before.parentNode === chatlog) chatlog.insertBefore(record, before);
    else chatlog.appendChild(record);
    chatFollow.stick();
    return record;
  }

  function modelUploadMsg(upload, before, addMarkers = true) {
    const existing = [...chatlog.querySelectorAll('.model-upload')].find(node => node.dataset.uploadId === upload.id);
    if (existing) addMarkers = false;
    if (addMarkers) timeMarkers(upload.timestamp);
    const record = document.createElement('div');
    const ok = upload.status === 'success';
    const active = upload.status === 'sending';
    record.className = 'source-access model-upload' + (ok || active ? '' : ' refused');
    record.dataset.uploadId = upload.id || '';
    record.setAttribute('role', 'note');
    const head = document.createElement('div');
    head.className = 'source-access-head';
    const label = document.createElement('strong');
    // DET-PAP-102: a file handed to a model running inside Papyrus never
    // travelled. The record is kept in full; only its wording differs, and no
    // provider is named as a recipient because there was none.
    const local = !!upload.local;
    label.textContent = t(local ? 'sources.modelFileHandoff' : 'sources.modelFileUpload');
    const badge = Signal.badge({
      variant: ok ? 'success' : active ? 'info' : 'caution',
      text: ok
        ? t(local ? 'sources.usedLocally' : 'sources.uploaded')
        : active ? t(local ? 'sources.preparingLocally' : 'share.sending')
        : upload.status === 'failed' ? t('sources.failed') : t('sources.refused'),
    });
    head.append(label, badge);
    const path = document.createElement('code');
    path.textContent = upload.path;
    const detail = document.createElement('span');
    const size = Number.isFinite(upload.size) ? formatFileSize(upload.size) : '';
    const destination = local ? t('sources.stayedOnThisMachine') : upload.provider;
    const scope = local ? '' : upload.scope;
    const scopeLabel = scope === 'auto' ? t('sources.autoApproved') : scope;
    detail.textContent = [upload.mime_type, size, upload.model_label || upload.model_id, destination, scopeLabel, upload.detail].filter(Boolean).join(' · ');
    record.append(head, path, detail);
    if (existing) existing.replaceWith(record);
    else if (before && before.parentNode === chatlog) chatlog.insertBefore(record, before);
    else chatlog.appendChild(record);
    chatFollow.stick();
    return record;
  }

  function nativeWebsiteBrowserAvailable() {
    return window.__PAPYRUS_NATIVE_CAPABILITIES__?.websiteBrowser?.version === 1;
  }

  function nativeWebsiteBrowserHost() {
    return nativeWebsiteBrowserAvailable()
      ? window.__PAPYRUS_NATIVE_CAPABILITIES__.websiteBrowser.host
      : null;
  }

  function postNativeWebsiteBrowser(message) {
    if (window.webkit?.messageHandlers?.papyrusWebsiteBrowser) {
      window.webkit.messageHandlers.papyrusWebsiteBrowser.postMessage(message);
      return true;
    }
    if (window.chrome?.webview) {
      window.chrome.webview.postMessage({ type: 'papyrus-website-browser', ...message });
      return true;
    }
    return false;
  }

  function nativeDocumentScreenshotAvailable() {
    return window.__PAPYRUS_NATIVE_CAPABILITIES__?.documentScreenshot?.version === 1;
  }

  function nativeDocumentScreenshotHost() {
    return nativeDocumentScreenshotAvailable()
      ? window.__PAPYRUS_NATIVE_CAPABILITIES__.documentScreenshot.host
      : null;
  }

  function postNativeDocumentScreenshot(message) {
    if (window.webkit?.messageHandlers?.papyrusDocumentScreenshot) {
      window.webkit.messageHandlers.papyrusDocumentScreenshot.postMessage(message);
      return true;
    }
    if (window.chrome?.webview) {
      window.chrome.webview.postMessage({ channel: 'papyrus-document-screenshot', ...message });
      return true;
    }
    return false;
  }

  async function websiteCaptureMsg(event, before) {
    const owner = activeConversationBinding();
    const response = await fetch(event.image_url, {
      headers: { 'Authorization': 'Bearer ' + token },
      cache: 'no-store',
    });
    if (!response.ok) throw new Error(t('website.previewUnavailable'));
    const blob = await response.blob();
    if (!owner.ownsView()) return;
    const objectUrl = URL.createObjectURL(blob);
    const record = document.createElement('div');
    record.className = 'source-access website-capture';
    record.setAttribute('role', 'note');
    const head = document.createElement('div');
    head.className = 'source-access-head';
    const label = document.createElement('strong');
    label.textContent = t('website.previewLabel');
    head.append(label, Signal.badge({ variant: 'info', text: t('website.captured') }));
    const image = document.createElement('img');
    image.className = 'source-thumb';
    image.alt = '';
    image.src = objectUrl;
    image.onload = image.onerror = () => URL.revokeObjectURL(objectUrl);
    const detail = document.createElement('span');
    detail.textContent = event.capture.title || event.capture.final_url;
    record.append(head, image, detail);
    if (before && before.parentNode === chatlog) chatlog.insertBefore(record, before);
    else chatlog.appendChild(record);
    chatFollow.stick();
  }

  // DET-PAP-096: what this answer used in total, including cheaper reuse.
  function formatTokenCount(value) {
    return PapyrusI18n.formatNumber(localeStore.get(), value);
  }

  // DET-PAP-450 (issue #1810): a time a local model stated: whole seconds
  // below a minute, minutes and two-digit seconds from there on.
  function formatSpentTime(milliseconds) {
    const seconds = Math.round(milliseconds / 1000);
    if (seconds < 60) return seconds + ' s';
    return Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0') + ' min';
  }

  // At and above this share of a known hold the note warns: the fullest
  // request came close to what the model can hold (issue #604).
  const USAGE_WARN_SHARE = 0.8;

  // REQ-PAP-124 / REQ-PAP-308: render one quiet note. A complete-turn total
  // is all-or-nothing and omitted when any counted call is unmeasured. Known
  // This answer categories and Document so far still render with partial or
  // unavailable labels. No placeholder, no invented zero.
  function formatUsageCategory(value) {
    if (!value || value.coverage === 'unavailable') return t('settings.usageUnavailable');
    const known = formatTokenCount(value.known);
    return value.coverage === 'partial' ? t('settings.usagePartial', { value: known }) : known;
  }

  function usageCategoryFacts(row) {
    if (!row) return null;
    return Signal.factsGrid({
      document,
      density: 'compact',
      facts: [
        { label: t('settings.usageInput'), value: formatUsageCategory(row.input) },
        { label: t('settings.usageThinking'), value: formatUsageCategory(row.thinking) },
        { label: t('settings.usageCache'), value: formatUsageCategory(row.cache) },
        { label: t('settings.usageOutput'), value: formatUsageCategory(row.output) },
      ],
    });
  }

  // REQ-PAP-019 / DET-PAP-016 (issue #934): under a reply whose turn changed
  // nothing, Papyrus states the one outcome it knows — never judging the reply.
  function noChangeMsg() {
    const note = Signal.turnNote({ text: t('chat.noChangesNote') });
    chatlog.appendChild(note);
    return note;
  }

  function usageMsg(usage) {
    if (!usage) return null;
    const completeTotal = Number.isFinite(usage.tokens);
    const answerFacts = usageCategoryFacts(usage.answer);
    const documentTokens = usage.document && Number.isFinite(usage.document.tokens)
      ? usage.document.tokens
      : null;
    const documentKnown = documentTokens !== null
      && (usage.document.coverage !== 'unavailable' || documentTokens > 0);
    if (!completeTotal && !answerFacts && !documentKnown) return null;
    const capacity = Number.isFinite(usage.context_window) && usage.context_window > 0
      ? usage.context_window
      : null;
    const share = capacity === null || !Number.isFinite(usage.context_used)
      ? null
      : usage.context_used / capacity;
    const near = completeTotal && share !== null && share >= USAGE_WARN_SHARE;
    const record = document.createElement('div');
    record.className = 'turn-usage' + (near ? ' warn' : '');
    record.setAttribute('role', 'note');
    const head = document.createElement('div');
    head.className = 'source-access-head';
    head.setAttribute('data-usage', 'answer');
    const label = document.createElement('strong');
    label.textContent = t('usage.label');
    head.append(label);
    if (completeTotal) {
      const badge = Signal.badge({
        variant: near ? 'caution' : 'info',
        text: t('usage.tokens', { tokens: formatTokenCount(usage.tokens) }),
      });
      head.append(badge);
    }
    record.append(head);
    if (completeTotal) {
      const detail = document.createElement('span');
      let detailText = t('usage.detail', {
        tokens: formatTokenCount(usage.tokens),
      });
      // DET-PAP-096 3a: reuse is mentioned exactly when the provider stated
      // some — a cached of 0, null, or absent appends nothing, no zero, no
      // placeholder. The fragment says "reused", never the mechanism.
      if (Number.isFinite(usage.cached) && usage.cached > 0) {
        detailText += ' · ' + t('usage.reused', { reused: formatTokenCount(usage.cached) });
      }
      // DET-PAP-450: what a local model did not read again has no price, so
      // it has its own words; both of its times, or neither.
      if (Number.isFinite(usage.reused) && usage.reused > 0) {
        detailText += ' · ' + t('usage.reusedLocal', { reused: formatTokenCount(usage.reused) });
      }
      if (Number.isFinite(usage.read_ms) && Number.isFinite(usage.write_ms)) {
        detailText += ' · ' + t('usage.timing', {
          read: formatSpentTime(usage.read_ms),
          write: formatSpentTime(usage.write_ms),
        });
      }
      detail.textContent = detailText;
      record.append(detail);
      record.title = detail.textContent;
    }
    if (answerFacts) record.append(answerFacts);
    if (documentKnown) {
      const running = document.createElement('div');
      running.className = 'source-access-head';
      running.setAttribute('data-usage', 'document');
      const runningLabel = document.createElement('strong');
      runningLabel.textContent = t('usage.documentLabel');
      const documentCoverage = usage.document && usage.document.coverage;
      const runningText = documentCoverage === 'partial'
        ? t('settings.usagePartial', { value: formatTokenCount(documentTokens) })
        : documentCoverage === 'unavailable'
          ? t('settings.usageUnavailable')
          : t('usage.documentTokens', { tokens: formatTokenCount(documentTokens) });
      const runningBadge = Signal.badge({
        variant: 'outline',
        text: runningText,
      });
      running.append(runningLabel, runningBadge);
      record.append(running);
    }
    if (near) {
      const advice = document.createElement('span');
      advice.className = 'usage-advice';
      advice.textContent = t('usage.nearLimit');
      record.append(advice);
    }
    chatlog.appendChild(record);
    chatFollow.stick();
    return record;
  }

  let chatSources = [];
  // REQ-PAP-228 / UT-PAP-465: source results belong to the initiating
  // document and identity, never whichever composer is visible on completion.
  function sourceRequestOwner() {
    const binding=activeConversationBinding();
    return {...binding,documentId:binding.id,fingerprint:binding.identity};
  }
  function sourceRequestIsCurrent(owner) {
    return Boolean(owner?.id && owner.ownsView() && conversationComposerCapabilities(owner).context);
  }
  async function requestSourceState(owner, suffix, options) {
    if (!sourceRequestIsCurrent(owner)) return;
    try {
      const result = await api(owner.apiBase + suffix, options);
      return sourceRequestIsCurrent(owner) ? result : undefined;
    } catch (error) {
      if (sourceRequestIsCurrent(owner)) throw error;
    }
  }
  let sourceDialogFeedback = null;
  function setSourceMessage(message = '', kind = 'info') {
    sourceDialogFeedback = message ? { text: message, kind } : null;
    conversationState().feedback = sourceDialogFeedback;
    // The dialog feedback always reflects the latest outcome — a closed dialog
    // must never reopen onto a stale in-progress message — and while the
    // dialog is closed the outcome additionally surfaces where the author is
    // (REQ-PAP-153: the explanation stays visible with the dialog closed).
    const titlebar = el('source-dialog-titlebar');
    if (titlebar) Signal.dialogTitlebar.configure(titlebar, { feedback: sourceDialogFeedback });
    if (message && !el('source-dialog')?.open) status(message, kind === 'error');
  }

  function folderIcon() {
    return Signal.materialIcon({ symbol: 'folder', size: 18 });
  }

  function fileIcon() {
    return Signal.materialIcon({ symbol: 'draft', size: 18 });
  }

  // REQ-PAP-153: a referenced document. Material Symbols "description", inlined
  // like every other icon in the chrome.
  function referenceIcon() {
    return Signal.materialIcon({ symbol: 'description', size: 18 });
  }

  const sourceThumbnailCache = new Map();
  function sourceThumbnailKey(owner, sourceId) {
    return `${owner && owner.fingerprint ? owner.fingerprint : ''}:${owner && owner.id ? owner.id : ''}:${sourceId || ''}`;
  }
  function clearSourceThumbnailUrls() {
    sourceThumbnailCache.forEach(url => URL.revokeObjectURL(url));
    sourceThumbnailCache.clear();
  }
  function pruneSourceThumbnailCache(owner, sources) {
    const prefix = `${owner && owner.fingerprint ? owner.fingerprint : ''}:${owner && owner.id ? owner.id : ''}:`;
    const activeIds = new Set((sources || []).map(source => source.id));
    for (const [key, url] of Array.from(sourceThumbnailCache.entries())) {
      if (key.startsWith(prefix)) {
        const sourceId = key.slice(prefix.length);
        if (!activeIds.has(sourceId)) {
          URL.revokeObjectURL(url);
          sourceThumbnailCache.delete(key);
        }
      } else {
        URL.revokeObjectURL(url);
        sourceThumbnailCache.delete(key);
      }
    }
  }
  function sourcesSignature(list) {
    return JSON.stringify((list || []).map(source => [
      source.id || '',
      source.name || '',
      source.kind || 'folder',
      source.in_context !== false,
      source.available !== false,
      source.size || 0,
      source.mime_type || '',
      source.path || '',
      source.reference_document_id || '',
      source.reference_status || '',
    ]));
  }

  function sourceVisual(source) {
    if (source.kind === 'document') return referenceIcon();
    if (source.kind === 'library_folder') return folderIcon();
    if (source.kind !== 'image' || !activeConversationBinding().id) return source.kind === 'folder' || !source.kind ? folderIcon() : fileIcon();
    const image = document.createElement('img');
    image.className = 'source-thumb';
    image.alt = source.name;
    const owner = activeConversationBinding();
    const cacheKey = sourceThumbnailKey(owner, source.id);
    if (sourceThumbnailCache.has(cacheKey)) {
      image.src = sourceThumbnailCache.get(cacheKey);
      return image;
    }
    fetch('/api'+owner.apiBase + '/sources/' + encodeURIComponent(source.id) + '/content', {
      headers: { 'Authorization': 'Bearer ' + token },
    }).then(response => {
      if (!response.ok) throw new Error('preview unavailable');
      return response.blob();
    }).then(blob => {
      if (!owner.ownsView()) return;
      const url = sourceThumbnailCache.has(cacheKey)
        ? sourceThumbnailCache.get(cacheKey)
        : URL.createObjectURL(blob);
      sourceThumbnailCache.set(cacheKey, url);
      if (image.isConnected) image.src = url;
    }).catch(() => { if (image.isConnected) image.replaceWith(fileIcon()); });
    return image;
  }

  async function removeSource(sourceId) {
    const owner = sourceRequestOwner();
    if (!sourceRequestIsCurrent(owner)) return;
    // The other half of DD-102's two faces: a source removed from the list
    // takes its mention out of the sentence, so the two can never drift apart.
    removeMentionOf(sourceId);
    await requestSourceState(owner, '/sources/' + encodeURIComponent(sourceId), { method: 'DELETE' });
    if (!sourceRequestIsCurrent(owner)) return;
    return refreshSources(owner);
  }

  function sourceDialogRecord(source) {
    const managed = source.kind === 'file' || source.kind === 'image';
    const folder = source.kind === 'folder' || !source.kind;
    // Issue #1424: one file on disk, read where it is.
    const diskFile = source.kind === 'disk_file';
    const unavailableFolder = (folder || diskFile) && source.available === false;
    const referenced = source.kind === 'document';
    // Issue #1434: a folder of the library, read live through its documents.
    const libraryFolder = source.kind === 'library_folder';
    if (libraryFolder) {
      const gone = source.available === false;
      return {
        id: source.id,
        title: source.name,
        detail: t('sources.libraryFolderDescription'),
        status: gone ? t('sources.libraryFolderUnavailable') : t('sources.folderBadge'),
        variant: gone ? 'caution' : 'info',
        leading: sourceVisual(source),
      };
    }
    return {
      id: source.id,
      title: source.name,
      detail: referenced
        ? t('sources.referenceDescription')
        : managed
          ? t('sources.managedMeta', { type: source.mime_type || t('sources.unknownType'), size: formatFileSize(source.size || 0) })
          : diskFile
            ? t('sources.diskFileMeta')
            : t('sources.folderMeta'),
      status: unavailableFolder
        ? (diskFile ? t('sources.fileUnavailable') : t('sources.folderUnavailable'))
        : referenced
          ? t('sources.documentBadge')
          : folder
            ? t('sources.folderBadge')
            : t('sources.fileBadge'),
      variant: unavailableFolder ? 'caution' : folder ? 'info' : 'outline',
      leading: sourceVisual(source),
    };
  }

  function composeSourceDialog(incompatible, modelLabel) {
    const previous = el('source-dialog');
    if (!previous || !window.PapyrusDialogControllers) return previous;
    const wasOpen = previous.open;
    const feedback = sourceDialogFeedback || (incompatible && chatSources.length
      ? { text: t('sources.cannotReadCanPlace', { model: modelLabel || t('sources.selectedModel') }), kind: 'info' }
      : null);
    let root = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'source-dialog',
      state: chatSources.length ? 'Attached sources' : 'Empty',
      mode: 'application',
      model: {
        className: 'dialog--medium',
        titleId: 'source-dialog-title',
        titlebarId: 'source-dialog-titlebar',
        closeLabel: t('action.close'),
        feedback,
        conversationTitle: activeConversationBinding().kind==='styleWorkspace' ? t('designWorkspace.title') : current?.title || t('docactions.untitled'),
        sources: chatSources.map(sourceDialogRecord),
        copy: {
          eyebrow: t('sources.dialogEyebrow'),
          title: t('sources.dialogTitle'),
          caption: t('sources.dialogCaption'),
          emptyTitle: t('sources.emptyTitle'),
          emptySupporting: t('sources.emptySupporting'),
          boundaryTitle: t('sources.boundaryTitle'),
          boundarySupporting: t('sources.boundarySupporting'),
          remove: t('action.remove'),
          removeAll: t('sources.removeAll'),
          addFolder: t('sources.addFolder'),
        },
      },
      actions: {
        remove: ({ dataset }) => removeSource(dataset.sourceId).catch(err => setSourceMessage(err.message, 'error')),
        'remove-all': removeAllSources,
        'add-folder': chooseSourceFolder,
      },
    });
    const capabilityFeedback = root.querySelector('.dialog-titlebar-feedback .snackbar');
    if (capabilityFeedback) capabilityFeedback.id = 'source-capability-feedback';
    if (wasOpen && !root.open) root.showModal();
    return root;
  }

  function composerSourceData(sources = chatSources) {
    return sources.map(source => ({
      id: source.id,
      name: source.name,
      kind: source.kind || 'folder',
      lane: source.in_context === false ? 'parking' : 'context',
      available: source.available !== false,
      warning: source.available === false
        ? t(source.kind === 'disk_file' ? 'sources.fileUnavailableOf'
          : source.kind === 'library_folder' ? 'sources.libraryFolderUnavailableOf'
            : 'sources.folderUnavailableOf', { name: source.name })
        : '',
      visual: source.kind === 'image' ? sourceVisual(source) : null,
    }));
  }

  function renderSources() {
    const context = conversationComposerCapabilities().context;
    // REQ-PAP-088 (DD-112, issue #1195): every model reads attached text files
    // and folders. Attaching, keeping, and removing sources stay enabled under
    // every model; `incompatible` drives only the explanation, raised when an
    // attached file is one this model cannot open.
    const incompatible = !!(context && activeConversationBinding().editable && availableModels.length
      && currentModel && unopenableSources().length);
    const model = availableModels.find(entry => entry.id === currentModel);
    const owner = activeConversationBinding();
    if (chatSources.length) pruneSourceThumbnailCache(owner, chatSources);
    else clearSourceThumbnailUrls();
    updateChatComposer({
      sources: context ? composerSourceData() : [],
      sourceCountLabel: t('sources.count', { count: chatSources.length }),
      capabilityNote: incompatible
        ? t('sources.cannotReadCanPlace', { model: model ? model.label : t('sources.selectedModel') })
        : '',
    });
    if (context) composeSourceDialog(incompatible, model && model.label);
    else if (el('source-dialog')?.open) el('source-dialog').close();
    updateSourceManagerState();
  }

  async function moveSourceContext(sourceId, inContext, owner = sourceRequestOwner()) {
    if (!sourceRequestIsCurrent(owner) || !activeConversationBinding().editable) return;
    let visible = false;
    const feedback = setTimeout(() => {
      if (!sourceRequestIsCurrent(owner)) return;
      visible = true;
      setSourceMessage(t('sources.protectingChange'));
    }, 1000);
    let state;
    try {
      state = await requestSourceState(owner, '/sources/' + encodeURIComponent(sourceId) + '/context', {
        method: 'PUT',
        body: JSON.stringify({ in_context: inContext }),
      });
    } catch (error) {
      if (sourceRequestIsCurrent(owner)) setSourceMessage(error.message || String(error), 'error');
      throw error;
    } finally {
      clearTimeout(feedback);
      if (visible && sourceRequestIsCurrent(owner) && state) {
        setSourceMessage();
        status(t('statusmsg.ready'));
      }
    }
    if (!state) return;
    chatSources = state.sources || [];
    renderSources();
    return chatSources;
  }

  async function refreshSources(owner = sourceRequestOwner(), options) {
    if (!owner.ownsView()) return;
    if (!owner.documentId || !conversationComposerCapabilities(owner).context || !activeConversationBinding().editable) {
      chatSources = [];
      renderSources();
      return chatSources;
    }
    const state = await requestSourceState(owner, '/sources');
    if (!state) return;
    const nextSources = state.sources || [];
    if (options && options.onlyIfChanged && sourcesSignature(nextSources) === sourcesSignature(chatSources)) {
      return chatSources;
    }
    chatSources = nextSources;
    renderSources();
    if (typeof refreshReferenceWorkspace === 'function') refreshReferenceWorkspace();
    return chatSources;
  }

  async function attachManagedFile(file, kind, documentId = activeConversationBinding().id, requestId = crypto.randomUUID(), ordinal = 0) {
    if (!documentId || !file || !file.size) throw new Error(t('sources.attachmentEmpty'));
    const owner = sourceRequestOwner();
    if (owner.documentId !== documentId || !sourceRequestIsCurrent(owner)) throw new Error(t('sources.docChangedBeforeAttach'));
    const before = new Set(chatSources.map(source => source.id));
    const extension = ({
      'image/png': '.png', 'image/jpeg': '.jpg', 'image/gif': '.gif',
      'image/webp': '.webp', 'image/bmp': '.bmp', 'image/heic': '.heic', 'image/heif': '.heif',
    })[file.type] || '';
    const fallbackName = kind === 'image'
      ? t('sources.pastedImageName', { timestamp: new Date().toISOString().replace(/[:.]/g, '-') }) + extension
      : t('sources.droppedFile');
    // REQ-PAP-093 (DD-112): attachment is model-independent, so no model
    // identity travels with the ingestion.
    const query = new URLSearchParams({
      name: file.name || fallbackName,
      mime_type: file.type || 'application/octet-stream',
      kind,
      request_id: requestId,
      ordinal: String(ordinal),
    });
    const state = await apiAttachment(
      owner.apiBase + '/sources/files?' + query,
      file
    );
    const added = (state.sources || []).filter(source => !before.has(source.id));
    // DD-112: a model switch mid-ingestion no longer invalidates the
    // attachment — sources are model-independent. Only a document change
    // makes the arrival stale.
    if (!sourceRequestIsCurrent(owner)) {
      // An identity switch also changes the API namespace. Never send cleanup
      // intended for the previous identity through the newly active one.
      if (activeFingerprint === owner.fingerprint) await Promise.all(added.map(source => api(
        owner.apiBase + '/sources/' + encodeURIComponent(source.id),
        { method: 'DELETE' }
      ).catch(() => {})));
      throw new Error(t('sources.docChangedBeforeAttach'));
    }
    chatSources = state.sources || [];
    renderSources();
    return added;
  }

  function classifyClipboardImages(items) {
    const supported = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp', 'image/tiff']);
    const images = Array.from(items || [])
      .filter(item => item && item.kind === 'file' && typeof item.type === 'string' && item.type.startsWith('image/'))
      .map(item => item.getAsFile())
      .filter(Boolean);
    return {
      accepted: images.filter(file => supported.has(file.type)),
      rejected: images.filter(file => !supported.has(file.type)),
    };
  }

  function openSourceDialog() {
    if (!conversationComposerCapabilities().context) return;
    setSourceMessage();
    renderSources();
    el('source-dialog').showModal();
  }

  chatHooks.addSource = openSourceDialog;
  chatHooks.removeSource = async sourceId => {
    const sources = await removeSource(sourceId);
    return sources && composerSourceData(sources);
  };
  chatHooks.moveSource = async (sourceId, lane) => {
    const sources = await moveSourceContext(sourceId, lane === 'context');
    return sources && composerSourceData(sources);
  };
  chatHooks.openSource = sourceId => {
    if (!conversationComposerCapabilities().context) return;
    const source = chatSources.find(entry => entry.id === sourceId);
    if (!source || !activeConversationBinding().id) return;
    const referencedId = source.kind === 'document' && String(source.path || '').startsWith('document://library/')
      ? String(source.path).slice('document://library/'.length) : '';
    if (referencedId) return openDoc(referencedId);
    if ((source.kind === 'folder' || source.kind === 'disk_file' || !source.kind) && source.available !== false) {
      return api(activeConversationBinding().apiBase + '/sources/' + source.id + '/reveal', { method: 'POST' });
    }
  };
  chatHooks.dropFiles = async (files, lane) => {
    const capabilities = conversationComposerCapabilities();
    if (!capabilities.context || !capabilities.fileDrop) return [];
    if (!activeConversationBinding().editable) return composerSourceData();
    const owner = sourceRequestOwner();
    const documentId = owner.documentId;
    const list = Array.from(files || []);
    if (!list.length) return composerSourceData();
    setSourceMessage(t('sources.copying', { count: list.length }));
    const requestId = crypto.randomUUID();
    const outcomes = await Promise.allSettled(list.map((file, ordinal) => attachManagedFile(file, 'file', documentId, requestId, ordinal)));
    if (!sourceRequestIsCurrent(owner)) return;
    const failed = outcomes.filter(outcome => outcome.status === 'rejected');
    if (failed.length) {
      const first = failed[0].reason && failed[0].reason.message ? failed[0].reason.message : t('sources.ingestionFailed');
      setSourceMessage(t('sources.attachOutcome', { attached: list.length - failed.length, failed: failed.length, message: first }));
    } else {
      setSourceMessage(t('sources.copied', { count: list.length }));
    }
    if (lane === 'parking') {
      const added = outcomes.flatMap(outcome => outcome.status === 'fulfilled' ? outcome.value : []);
      for (const source of added) {
        await moveSourceContext(source.id, false, owner);
        if (!sourceRequestIsCurrent(owner)) return;
      }
    }
    return composerSourceData();
  };

  chatinput.addEventListener('paste', event => {
    const items = Array.from(event.clipboardData && event.clipboardData.items || []);
    const classified = classifyClipboardImages(items);
    const images = [...classified.accepted, ...classified.rejected];
    const insertClipboardContent = (html, plain) => {
      const canSanitize = typeof PapyrusMarkdown !== 'undefined' && PapyrusMarkdown
        && typeof PapyrusMarkdown.sanitizeComposerHtml === 'function' && typeof document !== 'undefined';
      if (html && canSanitize) {
        const sanitized = PapyrusMarkdown.sanitizeComposerHtml(document, html);
        if (sanitized && sanitized.hasFormatting && sanitized.plainText) {
          const start = chatinput.selectionStart;
          const sel = typeof window !== 'undefined' && window.getSelection ? window.getSelection() : null;
          if (sel && sel.rangeCount && chatinput.contains(sel.anchorNode)) {
            const range = sel.getRangeAt(0);
            range.deleteContents();
            const lastInserted = sanitized.fragment.lastChild;
            range.insertNode(sanitized.fragment);
            if (lastInserted) {
              const after = document.createRange();
              after.setStartAfter(lastInserted);
              after.collapse(true);
              sel.removeAllRanges();
              sel.addRange(after);
            }
          } else {
            withoutMentionSync(() => chatinput.appendChild(sanitized.fragment));
            setComposerCaret(start + sanitized.plainText.length);
          }
          chatinput.dispatchEvent(new Event('input', { bubbles: true }));
          recognizePastedMentions(sanitized.plainText, start);
          return true;
        }
      }
      if (plain) {
        const text = String(plain).replace(/\r\n?|\u2028|\u2029/g, '\n');
        const start = chatinput.selectionStart;
        if (typeof document !== 'undefined' && typeof document.execCommand === 'function') {
          document.execCommand('insertText', false, text);
        } else {
          const end = chatinput.selectionEnd;
          chatinput.setRangeText(text, start, end, 'end');
        }
        chatinput.dispatchEvent(new Event('input', { bubbles: true }));
        recognizePastedMentions(text, start);
        return true;
      }
      return false;
    };
    if (!images.length || !conversationComposerCapabilities().context) {
      if (images.length) event.preventDefault();
      // DD-102: the composer accepts sanitized semantic HTML or plain text so no
      // foreign styles, classes, or scripts enter; mentions stay indivisible.
      const html = event.clipboardData && event.clipboardData.getData('text/html');
      const plain = event.clipboardData && event.clipboardData.getData('text/plain');
      if (html || plain) {
        event.preventDefault();
        insertClipboardContent(html, plain);
      }
      return;
    }
    event.preventDefault();
    const html = event.clipboardData && event.clipboardData.getData('text/html');
    const text = event.clipboardData && event.clipboardData.getData('text/plain');
    if (html || text) {
      insertClipboardContent(html, text);
    }
    if (!activeConversationBinding().editable) {
      status(t('sources.openEditableFirst'), true);
      return;
    }
    // REQ-PAP-093 (DD-112): attachment is model-independent — a pasted image
    // is accepted when Papyrus can embed or convert it, whatever the selected
    // model declares. The server re-checks the same rule.
    const { accepted, rejected } = classified;
    if (rejected.length) {
      status(t('sources.papyrusCannotUseTypes', { types: [...new Set(rejected.map(file => file.type || t('sources.thisImageType')))].join(', ') }), true);
    }
    if (!accepted.length) return;
    const owner = sourceRequestOwner();
    const documentId = owner.documentId;
    const requestId = crypto.randomUUID();
    Promise.allSettled(accepted.map((file, ordinal) => attachManagedFile(file, 'image', documentId, requestId, ordinal))).then(outcomes => {
      // REQ-PAP-228 / UT-PAP-465: attachment cleanup may reject after a
      // document switch; its aggregate feedback still belongs to the old owner.
      if (!sourceRequestIsCurrent(owner)) return;
      const failed = outcomes.filter(outcome => outcome.status === 'rejected');
      if (failed.length) {
        status(failed[0].reason && failed[0].reason.message ? failed[0].reason.message : t('sources.pasteFailed'), true);
      } else {
        status(t('sources.imagesPasted', { count: accepted.length }));
      }
    });
  });

  function isChooserCancellation(err) {
    return err && (err.message === 'folder selection was cancelled'
      || /User canceled|User cancelled|-128/.test(err.message || ''));
  }

  /**
   * Issue #1424 (REQ-PAP-083): what the approval question says for one chooser
   * selection. One folder keeps its own wording; a file, or several items,
   * names every one, and the approving action says what it grants.
   */
  function sourceApprovalCopy(items) {
    const folders = items.filter(item => item.kind === 'folder');
    const files = items.length - folders.length;
    // DD-131: Papyrus does not decide which of the author's folders are worth
    // searching. It says when one is larger than a search can cover and lets
    // them choose something narrower — the judgment only they can make.
    const tooLarge = folders
      .filter(item => item.measured && item.measured.exceeds_search)
      .map(item => (items.length > 1 ? item.name + ': ' : '') + t('sources.folderTooLargeToSearch', { count: item.measured.files }));
    const single = items.length === 1 ? items[0] : null;
    const ask = single && folders.length
      ? t('sources.allowFolderDetail', { path: single.path })
      : single
        ? t('sources.allowFileDetail', { path: single.path })
        : t('sources.allowItemsDetail', { paths: items.map(item => item.path).join('\n') });
    return {
      ask: [ask, ...tooLarge].join('\n\n'),
      yes: !files ? t('sources.allowFolderYes') : !folders.length ? t('sources.allowFileYes') : t('sources.allowAccessYes'),
      allowed: !files ? t('sources.folderAllowed') : !folders.length ? t('sources.fileAllowed') : t('sources.accessAllowed'),
    };
  }

  /**
   * Choose folders and files, ask, and decide (REQ-PAP-083): one round trip
   * shared by the add control and the `@` offer. A route that still answers
   * with one folder (`name`/`path`) is read as a one-item selection.
   * `beforeAsking` runs once the chooser has returned, before the question.
   */
  async function approveChosenSources(owner, beforeAsking) {
    const selection = await requestSourceState(owner, '/sources/choose', { method: 'POST' });
    if (!selection || !sourceRequestIsCurrent(owner)) return null;
    const items = Array.isArray(selection.items)
      ? selection.items
      : [{ name: selection.name, path: selection.path, kind: 'folder', measured: selection.measured }];
    if (beforeAsking) beforeAsking();
    const copy = sourceApprovalCopy(items);
    let allowed;
    if (items.length > 1) {
      allowed = await appConfirm(copy.ask, copy.yes, t('action.cancel'), 'primary', false, t('sources.allowItemsTitle', { count: items.length }));
    } else {
      allowed = await appConfirm(copy.ask, copy.yes, t('action.cancel'), 'primary', false, t('sources.allowFolderTitle', { name: items[0].name }));
    }
    if (!sourceRequestIsCurrent(owner)) return null;
    const state = await requestSourceState(
      owner, '/source-choices/' + encodeURIComponent(selection.request_id),
      { method: 'POST', body: JSON.stringify({ decision: allowed ? 'allow' : 'cancel' }) }
    );
    if (!state || !sourceRequestIsCurrent(owner)) return null;
    chatSources = state.sources || [];
    renderSources();
    return { allowed, items, copy };
  }

  async function chooseSourceFolder() {
    // REQ-PAP-228 / UT-PAP-465: selection, consent and decision are separate
    // asynchronous boundaries; none may act through a replacement owner.
    const owner = sourceRequestOwner();
    if (!sourceRequestIsCurrent(owner)) return;
    const sourceDialog = el('source-dialog');
    let selecting = true;
    setSourceMessage(t('sources.openingChooser'));
    try {
      const result = await approveChosenSources(owner, () => {
        selecting = false;
        setSourceMessage();
        // A native <dialog> occupies the browser top layer and would intercept
        // the shared confirmation overlay. Temporarily leave folder management,
        // make the grant decision at workspace level, then reopen it below.
        if (sourceDialog.open) sourceDialog.close();
      });
      if (!result) return;
      // Closing either chooser is intentionally silent: cancellation changes no
      // source state and must not be presented as an error or completed action.
      setSourceMessage(result.allowed ? result.copy.allowed : null);
      const refreshedDialog = el('source-dialog');
      if (!refreshedDialog.open) refreshedDialog.showModal();
    } catch (err) {
      if (!sourceRequestIsCurrent(owner)) return;
      if (selecting && isChooserCancellation(err)) {
        setSourceMessage();
        const refreshedDialog = el('source-dialog');
        if (!refreshedDialog.open) refreshedDialog.showModal();
        return;
      }
      setSourceMessage(err.message, 'error');
      const refreshedDialog = el('source-dialog');
      if (!refreshedDialog.open) refreshedDialog.showModal();
    }
  }
  async function removeAllSources() {
    // REQ-PAP-228 / UT-PAP-465: bulk removal has the same document/identity
    // boundary as individual lane actions, including success/error feedback.
    const owner = sourceRequestOwner();
    if (!sourceRequestIsCurrent(owner)) return;
    try {
      const state = await requestSourceState(owner, '/sources', { method: 'DELETE' });
      if (!state || !sourceRequestIsCurrent(owner)) return;
      chatSources = state.sources || [];
      renderSources();
      setSourceMessage(t('sources.allRemoved'));
    } catch (err) {
      if (sourceRequestIsCurrent(owner)) setSourceMessage(err.message, 'error');
    }
  }

  function requestSymlinkConsent(event) {
    const dialog = el('source-consent-dialog');
    el('source-consent-link').textContent = event.link_path;
    el('source-consent-target').textContent = event.target_path;
    el('source-consent-scope').textContent = event.target_kind === 'directory'
      ? t('consent.symlinkScopeDirectory')
      : t('consent.symlinkScopeFile');
    return new Promise(resolve => {
      let settled = false;
      const finish = decision => {
        if (settled) return;
        settled = true;
      window.PapyrusDialogControllers.configure(dialog, {});
      dialog.removeEventListener('cancel', cancel);
        if (dialog.open) dialog.close();
        resolve(decision);
      };
      const cancel = e => { e.preventDefault(); finish('deny'); };
      dialog.addEventListener('cancel', cancel);
      window.PapyrusDialogControllers.configure(dialog, {
        deny: () => finish('deny'),
        once: () => finish('once'),
        always: () => finish('always'),
      });
      dialog.showModal();
      el('source-consent-deny').focus();
    });
  }

  function requestFileUploadConsent(event) {
    const dialog = el('file-upload-consent-dialog');
    const fileName = event.path.split(/[\\/]/).pop() || event.path;
    el('file-upload-consent-title').textContent = t('upload.titleSpecific', {
      file: fileName,
      provider: event.model_label || event.provider,
    });
    el('file-upload-consent-path').textContent = event.path;
    el('file-upload-consent-type').textContent = formatFileSize(event.size);
    el('file-upload-consent-destination').textContent = event.model_label || event.provider;
    return new Promise(resolve => {
      let settled = false;
      const finish = decision => {
        if (settled) return;
        settled = true;
      window.PapyrusDialogControllers.configure(dialog, {});
      dialog.removeEventListener('cancel', cancel);
        if (dialog.open) dialog.close();
        resolve(decision);
      };
      const cancel = e => { e.preventDefault(); finish('deny'); };
      dialog.addEventListener('cancel', cancel);
      window.PapyrusDialogControllers.configure(dialog, {
        deny: () => finish('deny'),
        file: () => finish('file'),
        turn: () => finish('turn'),
        chat: () => finish('chat'),
      });
      dialog.showModal();
      el('file-upload-consent-deny').focus();
    });
  }

  function illustrationProgressLabel(ev) {
    if (ev.stage === 'downloading') {
      if (typeof ev.bytes_total === 'number' && ev.bytes_total > 0 && typeof ev.bytes_done === 'number') {
        const percent = Math.min(100, Math.round((ev.bytes_done / ev.bytes_total) * 100));
        return t('illustrations.progressDownloading', {
          percent,
          done: formatFileSize(ev.bytes_done),
          total: formatFileSize(ev.bytes_total),
        });
      }
      return t('illustrations.progressDownloadingStart');
    }
    if (ev.stage === 'generating') return t('illustrations.progressGenerating');
    if (ev.stage === 'embedding') return t('illustrations.progressEmbedding');
    return null;
  }

  function requestIllustrationCloudConsent(event) {
    const providerLabel = event.provider || 'Google Gemini';
    const dialog = window.PapyrusDialogControllers.mount('file-upload-consent-dialog', {
      Signal,
      document,
      mode: 'application',
      deferActions: true,
      model: {
        title: t('illustrations.consentTitle', { provider: providerLabel }),
        file: event.prompt_preview || '',
        size: String(event.reference_count || 0),
        provider: event.writing_model_label || '',
        purpose: providerLabel,
        fieldIds: {
          file: 'illustration-cloud-consent-prompt',
          size: 'illustration-cloud-consent-refs',
          provider: 'illustration-cloud-consent-writing',
          purpose: 'illustration-cloud-consent-destination',
        },
        actionIds: {
          deny: 'illustration-cloud-consent-deny',
          file: 'illustration-cloud-consent-local',
          turn: 'illustration-cloud-consent-once',
          chat: 'illustration-cloud-consent-chat',
        },
        copy: {
          eyebrow: t('illustrations.consentEyebrow'),
          title: t('illustrations.consentTitle', { provider: providerLabel }),
          fileLabel: t('illustrations.consentPromptLabel'),
          sizeLabel: t('illustrations.consentRefsLabel'),
          providerLabel: t('illustrations.consentWritingLabel'),
          purposeLabel: t('illustrations.consentDestinationLabel'),
          boundaryTitle: t('illustrations.consentBoundaryTitle'),
          boundarySupporting: t('illustrations.consentBoundaryDetail', { provider: providerLabel }),
          badge: t('illustrations.consentBadge'),
          deny: t('consent.deny'),
          fileAction: t('illustrations.switchToLocal'),
          turn: t('illustrations.allowOnce'),
          chat: t('illustrations.allowChat'),
        },
      },
    });
    dialog.id = 'illustration-cloud-consent-dialog';
    document.body.appendChild(dialog);
    return new Promise(resolve => {
      let settled = false;
      const finish = decision => {
        if (settled) return;
        settled = true;
        window.PapyrusDialogControllers.configure(dialog, {});
        dialog.removeEventListener('cancel', cancel);
        if (dialog.open) dialog.close();
        dialog.remove();
        resolve(decision);
      };
      const cancel = e => { e.preventDefault(); finish('deny'); };
      dialog.addEventListener('cancel', cancel);
      window.PapyrusDialogControllers.configure(dialog, {
        deny: () => finish('deny'),
        file: () => {
          finish('deny');
          headerHooks.settingsPage?.('tools');
        },
        turn: () => finish('once'),
        chat: () => finish('chat'),
      });
      dialog.showModal();
      el('illustration-cloud-consent-deny')?.focus();
    });
  }

  // Strip a trailing partial occurrence of the close marker so half-arrived
  // markers never flash in the canvas.
  function trimPartialClose(text) {
    for (let n = DOC_CLOSE.length - 1; n > 0; n--) {
      if (text.endsWith(DOC_CLOSE.slice(0, n))) return text.slice(0, -n);
    }
    return text;
  }

  function turnEventLabel(ev, state, model) {
    if (ev.type === 'phase') return ev.phase === 'loading' ? t('chatflow.loadingModel') : ev.phase === 'routing'
      ? t(model?.family === 'gemini' ? 'gemini.routing' : model?.family === 'anthropic' ? 'anthropic.routing' : 'openai.routing') : t('chatflow.generating');
    if (ev.type === 'delta') return t('chatflow.generating');
    if (ev.type === 'tool') return t('chatflow.toolStep', { activity: toolLabel(ev.name), step: state.steps + 1 });
    if (ev.type === 'skill') return t('chatflow.skillPending', { name: ev.name });
    const keys = { source_consent_required: 'consent.waitingSymlink', file_upload_consent_required: 'consent.waitingUpload',
      website_consent_required: 'website.waitingConsent', website_browser_request: 'website.capturing',
      illustration_cloud_consent_required: 'illustrations.waitingConsent', loop_limit_reached: 'chatflow.stoppingLoop',
      user_question_required: 'chat.questions.waiting', user_question_resolved: 'chat.questions.continuing' };
    if (keys[ev.type]) return t(keys[ev.type]);
    if (ev.type === 'illustration_progress') return illustrationProgressLabel(ev) || t('chatflow.generating');
    if (ev.type === 'model_file_upload' && ev.upload?.status === 'sending') return t(ev.upload.local ? 'chatflow.localHandoffPending' : 'chatflow.uploadingApprovedPending');
    return null;
  }
  function providerMemoryMsg(ev, before) {
    const record = document.createElement('div'); record.className = 'source-access'; record.setAttribute('role', 'note');
    const head = document.createElement('div'); head.className = 'source-access-head';
    const label = document.createElement('strong'); label.textContent = t('chain.label'); head.append(label);
    const detail = document.createElement('span');
    detail.textContent = t(ev.cleanup_pending ? 'provider.cleanupPending' : ev.persistent ? 'provider.retention' : 'chain.notice',
      { provider: ev.provider === 'xai' ? 'Grok' : ev.provider === 'gemini' ? 'Gemini' : ev.provider || ev.model });
    record.append(head, detail); record.title = detail.textContent;
    if (before?.parentNode === chatlog) chatlog.insertBefore(record, before); else chatlog.appendChild(record);
    chatFollow.stick();
  }
  function renderConversationTurn(state, overlay, contentOwned = false) {
    let reply;
    if (overlay) {
      chatMsg('user', overlay.message, false, overlay.timestamp, overlay.references || null);
      const terminal = overlay.terminal;
      if (overlay.plan && !contentOwned) {
        const entry = PapyrusDeliveryPlan.render(PapyrusDeliveryPlan.project(overlay.plan, { live: !terminal, t }), { document, Signal, t });
        if (!terminal) entry.setAttribute('data-plan-live', '');
        chatlog.appendChild(entry);
      }
      reply = chatMsg('assistant', terminal
        ? terminal.visible || noticeWording(terminal.notice, '') || terminal.reply || (terminal.changed ? t('chat.updated') : t('chat.noReply'))
        : overlay.text, !terminal, overlay.timestamp);
      if (terminal && terminal.changed === false && !contentOwned) noChangeMsg();
      for (const event of overlay.records) {
        if (event.type === 'model_route') routeMsg(event.route, reply);
        else if (event.type === 'source_access') sourceAccessMsg(event.access, reply, false);
        else if (event.type === 'model_file_upload') modelUploadMsg(event.upload, reply, false);
        else if (event.type === 'website_capture') websiteCaptureMsg(event, reply).catch(() => {});
        else if (event.type === 'provider_memory') providerMemoryMsg(event, reply);
        else if (event.type === 'user_question_resolved' && typeof questionSummaryMsg === 'function') questionSummaryMsg(event.exchange, reply);
      }
      if (terminal?.usage) { usageMsg(terminal.usage); overlay.usageProjected = true; }
      const session = selectedDocumentTurn();
      if (session?.liveTurn) session.liveTurn.pending = reply;
    }
    if (state.retry) {
      reply = reply || chatlog.querySelector('.msg.assistant:last-of-type') || chatlog.lastElementChild;
      if (reply) {
        const action = state.retry;
        const button = Signal.button({ className: 'btn--ghost', text: t(action.key) });
        button.onclick = () => { button.remove(); action.run(); };
        reply.appendChild(button); openAiRetryAction = { ticket: action.ticket, button, state };
      }
    }
  }
  async function sendChat(message, commentTarget, skill, originalRequest, openaiSelectionOverride, reviewAction, contentOwner = null, turnOptions = null, onAdmitted = null, recovery = null, richOptions = null) {
    function buildOptimisticTurnReferences(commentTargetArg, skillArg, richArg) {
      const rich = richArg || {};
      const skillsList = Array.isArray(rich.skills) && rich.skills.length
        ? rich.skills.slice()
        : (skillArg ? [skillArg] : []);
      const mentionIds = Array.isArray(rich.mentions) ? rich.mentions : [];
      const activeSources = typeof chatSources !== 'undefined' ? chatSources : [];
      const mentionsList = [];
      const seen = new Set();
      const docPrefix = 'document://library/';
      const folderPrefix = 'folder://library/';
      const pillLabelFor = sourceId => {
        if (typeof chatinput === 'undefined' || !chatinput || typeof Mentions === 'undefined' || !Mentions) return '';
        const pills = chatinput.querySelectorAll ? [...chatinput.querySelectorAll('.' + Mentions.MENTION_CLASS)] : [];
        const found = pills.find(node => node.getAttribute(Mentions.SOURCE_ATTR) === sourceId);
        return found ? String(found.textContent || '').replace(/^@/, '') : '';
      };
      for (const id of mentionIds) {
        if (!id || seen.has(id)) continue;
        const source = activeSources.find(s => s.id === id);
        if (source) {
          seen.add(id);
          const isDoc = typeof source.path === 'string' && source.path.startsWith(docPrefix);
          const isFolder = typeof source.path === 'string' && source.path.startsWith(folderPrefix);
          mentionsList.push({
            source_id: source.id,
            kind: isDoc ? 'library_document' : isFolder ? 'library_folder' : (source.kind || 'folder'),
            label: source.name || '',
            document_id: isDoc ? source.path.slice(docPrefix.length) : undefined,
            folder_id: isFolder ? source.path.slice(folderPrefix.length) : undefined,
          });
        } else if (typeof id === 'string' && id.startsWith(docPrefix)) {
          const docId = id.slice(docPrefix.length);
          if (!docId) continue;
          seen.add(id);
          const route = typeof libraryProjection !== 'undefined' && libraryProjection && typeof activeFingerprint !== 'undefined'
            ? libraryProjection.routes.get(activeFingerprint + '/document/' + docId)
            : null;
          mentionsList.push({
            source_id: id,
            kind: 'library_document',
            label: route?.meta?.title || pillLabelFor(id) || docId,
            document_id: docId,
          });
        } else if (typeof id === 'string' && id.startsWith(folderPrefix)) {
          const folderId = id.slice(folderPrefix.length);
          if (!folderId) continue;
          seen.add(id);
          const route = typeof libraryProjection !== 'undefined' && libraryProjection && typeof activeFingerprint !== 'undefined'
            ? libraryProjection.routes.get(activeFingerprint + '/folder/' + folderId)
            : null;
          mentionsList.push({
            source_id: id,
            kind: 'library_folder',
            label: route?.title || pillLabelFor(id) || folderId,
            folder_id: folderId,
          });
        }
      }
      let commentReference = rich.commentReference || null;
      if (!commentReference && commentTargetArg && typeof DOMParser === 'function') {
        try {
          const parsed = new DOMParser().parseFromString(commentTargetArg, 'text/html');
          const elRoot = parsed.body && parsed.body.firstElementChild;
          const text = ((elRoot ? elRoot.textContent : parsed.body?.textContent) || '').split(/\s+/).filter(Boolean).join(' ');
          const fallback = elRoot ? (elRoot.getAttribute('alt') || elRoot.getAttribute('aria-label') || elRoot.getAttribute('title') || '').trim() : '';
          const tag = elRoot ? String(elRoot.tagName || '').toLowerCase() : null;
          const quote = (text || fallback || (tag ? '[' + tag + ']' : '')).slice(0, 240);
          const anchor = elRoot ? elRoot.getAttribute('data-papyrus-anchor') : null;
          if (quote) commentReference = { quote, anchor: anchor || null, tag };
        } catch (_) {}
      }
      return {
        comment_reference: commentReference,
        mentions: mentionsList,
        skills: skillsList,
      };
    }
    const backgroundTarget = !contentOwner && richOptions?.backgroundTarget ? richOptions.backgroundTarget : null;
    const isBackgroundTurn = Boolean(backgroundTarget);
    const delegatedHandoff = richOptions?.delegatedHandoff === true;
    if (!isBackgroundTurn && typeof documentPresentationPending !== 'undefined' && documentPresentationPending) return;
    // REQ-PAP-362 / DET-PAP-355: a confirmed scope keeps its captured token
    // through continuation; admission never refreshes an expired approval.
    if (turnOptions && (contentOwner || isBackgroundTurn || reviewAction || !PapyrusParallelPassages.admitted(turnOptions, parallelPassageBinding()))) {
      status(t('parallelPassages.stale'), true); return;
    }
    const restoreComposerAfterTurn = !isBackgroundTurn && document.activeElement === chatinput;
    originalRequest = originalRequest || message;
    const turnDocumentId = backgroundTarget ? backgroundTarget.documentId : (contentOwner ? contentOwner.id : current && current.id);
    const turnRegistryKey = documentTurnKey(activeFingerprint, turnDocumentId);
    const turnAlreadyActive = contentOwner ? Boolean(contentTurnSession || documentTurns.size)
      : isBackgroundTurn ? documentTurns.has(turnRegistryKey)
      : Boolean(contentTurnSession || documentTurns.has(turnRegistryKey));
    console.log('[papyrus] sendChat called', { current: current && current.id, turnDocumentId, isBackgroundTurn, streaming, message, commentTarget, skill });
    if ((!turnDocumentId && !contentOwner) || turnAlreadyActive) {
      console.warn('[papyrus] sendChat aborted early', { hasCurrent: !!current, turnAlreadyActive });
      if (isBackgroundTurn) backgroundTarget.onSettled?.({ ok: false, changed: false, error: t('chat.openDocumentRefusedBusy') });
      return;
    }
    // REQ-PAP-285 / ST-PAP-229: comments, review actions and retries share
    // admission with the composer before any turn state or transport changes.
    if (!selectedModelIsAvailable()) {
      const missingMsg = t('load.labelKeyMissing', { label: currentModel || '' });
      if (isBackgroundTurn) backgroundTarget.onSettled?.({ ok: false, changed: false, error: missingMsg });
      else status(missingMsg, true);
      return;
    }
    // REQ-PAP-195 / REQ-PAP-427: capture the visible choice now; a later UI change
    // cannot alter the authorized turn, and other providers receive nothing.
    const capturedChoice = DocumentWorkspace.cleanChoice(
      contentOwner ? conversationChoice() : workspaceChoice(turnDocumentId),
      conversationChoice(),
    );
    const turnModelId = capturedChoice ? capturedChoice.model : currentModel;
    const selectedModel = availableModels.find(entry => entry.id === turnModelId) || modelCatalogue.find(entry => entry.id === turnModelId);
    const turnApiBase = contentOwner ? contentOwner.apiBase : '/documents/' + turnDocumentId;
    const ownsTurnView = () => !isBackgroundTurn && activeFingerprint === turnOwner.identityId && (contentOwner ? contentOwner.ownsView() : Boolean(activeConversationBinding().kind==='document' && current && current.id === turnDocumentId));
    const updateTurnEntry = patch => { if (!contentOwner) updateWorkspaceEntry(turnDocumentId, patch); };
    const turnOwner = DocumentWorkspace.turnOwner({ identityId: activeFingerprint, documentId: turnDocumentId, conversationId: turnDocumentId,
      choice: capturedChoice || turnModelId, generation: isBackgroundTurn ? 0 : documentPresentation });
    const admissionView = activeConversationBinding();
    // REQ-PAP-361 / DET-PAP-354: retain the clicked owner and choices across
    // draft settlement, then admit once against that same live conversation.
    if (!contentOwner && !isBackgroundTurn && typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return;
    if (!contentOwner && !isBackgroundTurn && (!admissionView.ownsView() || documentPresentation !== turnOwner.generation
        || documentPresentationPending || contentTurnSession || documentTurns.has(turnRegistryKey))) return;
    if (isBackgroundTurn && (activeFingerprint !== turnOwner.identityId || documentTurns.has(turnRegistryKey))) {
      backgroundTarget.onSettled?.({ ok: false, changed: false, error: t('chat.openDocumentRefusedBusy') });
      return;
    }
    if (turnOptions && !PapyrusParallelPassages.admitted(turnOptions, parallelPassageBinding())) {
      status(t('parallelPassages.stale'), true); return;
    }
    if (isBackgroundTurn) {
      workspaceState = DocumentWorkspace.reduce(workspaceState, {
        type: 'ensure-background',
        documentId: turnDocumentId,
        entry: { title: backgroundTarget.title || 'Untitled', activity: 'busy' },
      });
      persistWorkspace();
      renderDocumentTabs();
    } else {
      invalidateOpenAiRetry();
      clearTurnActions();
    }
    const viewState = isBackgroundTurn
      ? conversationState({ kind: 'document', identity: activeFingerprint, id: turnDocumentId })
      : conversationState();
    // REQ-PAP-402: Try again's instruction takes the place of the failed
    // attempt it replaces, two stored turns earlier.
    const turnHistoryCount = recovery?.replacesFailure ? Math.max(0, viewState.historyCount - 2) : viewState.historyCount;
    const presentation = DocumentWorkspace.turnPresentation(message, turnHistoryCount, t('chat.preparing'));
    viewState.turn = presentation;
    const controller = new AbortController();
    // Issue #1049: `finished` resolves once the turn has fully left the
    // registry, so a request that arrived meanwhile can follow it.
    let finishTurnSession;
    const turnSession = { identityId: turnOwner.identityId, documentId: turnDocumentId, controller,
      activityLabel: '', liveTurn: null, pendingQuestion: null, contentOwner, presentation, replacesFailure: recovery?.replacesFailure || null, continuePlan: recovery?.continuePlan === true,
      finished: new Promise(resolve => { finishTurnSession = resolve; }) };
    if (contentOwner) contentTurnSession = turnSession;
    else documentTurns.set(turnRegistryKey, turnSession);
    // REQ-PAP-423 / DET-PAP-428 (issue #1702): the turn's delivery plan, its
    // one conversation entry, and the step label every surface shows.
    let planState = null;
    let planLive = false;
    let planEntry = null;
    let libraryItemsState = null;
    let libraryItemsEntry = null;
    let createdDocumentHandoff = null;
    let createdDocumentHandoffTicket = null;
    let openedDocumentHandoff = null;
    let openedDocumentHandoffTicket = null;
    let refusedNoticeKeys = [];
    let backgroundErrorMessage = null;
    let backgroundReloadIfOpen = false;
    const planActivity = () => {
      if (!planState || !planLive) return null;
      const progress = PapyrusDeliveryPlan.project(planState, { live: true, t }).progress;
      return progress ? progress.label : null;
    };
    const showPlan = () => {
      if (!planState || !ownsTurnView()) return;
      const model = PapyrusDeliveryPlan.project(planState, { live: planLive, t });
      if (!planEntry || !planEntry.isConnected) planEntry = chatlog.querySelector('[data-delivery-plan][data-plan-live]');
      if (planEntry && planEntry.isConnected) {
        PapyrusDeliveryPlan.update(planEntry, model, { document, Signal, t });
        if (!planLive) planEntry.removeAttribute('data-plan-live');
      } else {
        planEntry = PapyrusDeliveryPlan.render(model, { document, Signal, t });
        planEntry.setAttribute('data-plan-live', '');
        const reply = turnSession.liveTurn?.pending;
        if (reply && reply.parentNode === chatlog) chatlog.insertBefore(planEntry, reply);
        else chatlog.appendChild(planEntry);
      }
      const label = planActivity();
      if (label) {
        setTurnComposerActivity(label);
        status(label);
      }
      chatFollow.stick();
    };
    // CONFORMANCE: REQ-PAP-437 / UT-PAP-1119
    // DET-PAP-452 (issue #1810): a local model's turn adds its minutes and
    // steps to whatever the label says, from the first full minute on. A
    // hosted turn has no such state and keeps its labels.
    const turnProgress = selectedModel?.local === true
      ? globalThis.PapyrusReasoningSummary.createTurnProgress({ local: true }) : null;
    let turnProgressTimer = null;
    const applyTurnActivity = text => {
      turnSession.activityLabel = text;
      if (isBackgroundTurn) {
        backgroundTarget.onActivity?.(text);
        return;
      }
      if (ownsTurnView() && activeFingerprint === turnSession.identityId) {
        turnActivityLabel = text;
        updateChatComposer({ activity: { active: Boolean(text), label: text } });
      }
    };
    const setTurnComposerActivity = label => {
      const text = label == null || label === '' ? '' : String(planActivity() || label);
      applyTurnActivity(turnProgress ? turnProgress.label(t, text) : text);
    };
    const setTurnMessage = text => {
      presentation.text = text;
      const mounted = turnSession.liveTurn?.pending;
      if (ownsTurnView() && mounted?.isConnected) setMsgText(mounted, 'assistant', text);
    };
    // REQ-PAP-047 / DET-PAP-016 4a3 (issue #1662): once the model starts
    // research tasks the turn waits for them; what it shows is their progress,
    // then the writing, never the planning step it started from. Rows that
    // were in the dialog before the wait opened belong to earlier turns.
    let researchWait = null;
    const openResearchWait = () => {
      researchWait = new Set([...chatlog.querySelectorAll('[data-helper-job]')].map(row => row.getAttribute('data-helper-job')));
    };
    turnSession.researchWaiting = () => Boolean(researchWait);
    turnSession.showResearchActivity = () => {
      if (!researchWait || !ownsTurnView()) return;
      const states = [...chatlog.querySelectorAll('[data-helper-job]')]
        .filter(row => !researchWait.has(row.getAttribute('data-helper-job')))
        .map(row => row.getAttribute('data-helper-state'));
      const label = globalThis.PapyrusReasoningSummary.researchActivityLabel(t, states);
      if (!label) return;
      setTurnComposerActivity(label);
      status(label);
      setTurnMessage(label);
    };
    reconcileTurnComposer();
    if (!isBackgroundTurn) updateTurnEntry({ activity: 'busy' });
    let pending = null;
    let openAiExecutionStarted = false;
    let openAiRoute = null;
    let terminalOutcome = { changed: false };
    // REQ-PAP-047 / DET-PAP-016 4a2 (issue #1619): the model's activity inside
    // one step and when that step began, refreshed while it stands.
    let modelActivity = null;
    let modelActivityTimer = null;
    let uploadPendingLabel = false;
    const stopModelActivity = () => {
      modelActivity = null;
      if (modelActivityTimer) clearInterval(modelActivityTimer);
      modelActivityTimer = null;
    };
    const showModelActivity = () => {
      if (!modelActivity) return;
      const minutes = turnProgress ? 0 : (Date.now() - modelActivity.since) / 60000;
      const label = globalThis.PapyrusReasoningSummary.modelActivityLabel(t, modelActivity.activity, modelActivity.query, minutes);
      if (!label) return;
      setTurnComposerActivity(label);
      status(label);
      if (uploadPendingLabel && !presentation.answerVisible && !presentation.summary) {
        setTurnMessage(label);
        uploadPendingLabel = false;
      }
    };
    let listeningPrepared = false;
    let contentCompletion = null;
    let completed = false;
    let admissionRefused = false;
    let draftSettlementError = null;
    // Everything that mutates the UI for this turn lives inside the try, so a
    // throw while setting up still reaches the finally that hands the header
    // and the composer back (REQ-PAP-120 / DET-PAP-092 3).
    const foregroundLockHeader = lockHeader;
    try {
      turnExecution: {
      const lockHeader = isBackgroundTurn ? () => {} : foregroundLockHeader;
      if (typeof onAdmitted === 'function') onAdmitted();
      // Snapshot the true pre-turn header before anything below disables
      // pieces of it (background turns shadow lockHeader to a no-op above).
      lockHeader();
      const turnIsBackground = typeof isBackgroundTurn !== 'undefined' && isBackgroundTurn;
      const turnIsDelegated = typeof delegatedHandoff !== 'undefined' && delegatedHandoff;
      if (!turnIsBackground) {
        setChatEnabled(false);
        if (!contentOwner) setDocEnabled(false);
        // Stop control (REQ-PAP-047): the Send button becomes Stop while a turn runs.
        updateChatComposer({ busy: true, disabled: false });
        setTurnComposerActivity(t('chat.preparing'));
      }
      if (contentOwner && !await contentOwner.prepare(message, turnOwner.choice, controller.signal)) {
        admissionRefused = true;
        break turnExecution;
      }
      // REQ-PAP-314 / UT-PAP-574: preparation can await owner recovery.
      // Stop and navigation remain authoritative before the captured POST.
      controller.signal.throwIfAborted();
      if (contentOwner && !ownsTurnView()) { admissionRefused = true; break turnExecution; }
      if (!contentOwner && !turnIsBackground && typeof turnDocumentId !== 'undefined' && turnDocumentId) {
        viewState.suppressNextStoppedHistory = false;
        if (typeof conversationFollowState !== 'undefined') {
          const followEntry = conversationFollowState.get(turnDocumentId);
          conversationFollowState.set(turnDocumentId, {
            token: followEntry?.token || null,
            active: Boolean(followEntry?.active),
            wasLocal: true,
          });
        }
      }
      const turnRich = typeof richOptions !== 'undefined' ? richOptions : null;
      const turnReferences = turnIsBackground
        ? { comment_reference: null, mentions: [], skills: skill ? [skill] : [] }
        : (typeof buildOptimisticTurnReferences === 'function'
            ? buildOptimisticTurnReferences(commentTarget, skill, turnRich)
            : { comment_reference: null, mentions: [], skills: skill ? [skill] : [] });
      if (!turnIsBackground) {
        chatMsg('user', message, false, null, turnReferences);
        pending = chatMsg('assistant', t('chat.preparing'), true);
      }
      turnSession.liveTurn = { controller, pending, silentModelChange: false, contentOwner };
      if (ownsTurnView()) liveTurn = turnSession.liveTurn;
      const sendSkills = turnReferences.skills;
      const sendMentions = (!turnIsBackground && Array.isArray(turnRich?.mentions)) ? turnRich.mentions.filter(Boolean) : [];
      console.log('[papyrus] POST /api/documents/' + turnOwner.documentId + '/chat', { message, commentTarget, delegatedHandoff: turnIsDelegated });
      const res = await fetch('/api' + turnApiBase + '/chat', {
        method: 'POST',
        headers: {
          'Authorization': 'Bearer ' + token,
          'Content-Type': 'application/json',
          // DET-PAP-068: the view this turn is based on, so a turn started
          // from a stale view is refused now rather than after the model has
          // run. Omitted rather than sent empty when no token is held: the
          // server then guards the commit with the state it read at turn
          // start, which still cannot lose a concurrent change.
          ...(turnOptions ? { 'If-Match': turnOptions.expectedVersion }
            : !contentOwner && !turnIsBackground && versionTokens.has(turnOwner.documentId) ? { 'If-Match': versionTokens.get(turnOwner.documentId) } : {}),
        },
        body: JSON.stringify({
          ...(contentOwner ? contentOwner.requestFields() : {}),
          ...(turnOptions ? { parallel_replacement: turnOptions.parallelReplacement } : {}),
          message,
          comment_target: commentTarget || null,
          model_choice: turnOwner.choice,
          skill: skill || sendSkills[0] || null,
          ...(sendSkills.length ? { skills: sendSkills } : {}),
          ...(sendMentions.length ? { mentions: sendMentions } : {}),
          review_action: reviewAction || null,
          native_website_browser: turnIsBackground ? null : nativeWebsiteBrowserHost(),
          ...(!turnIsBackground && typeof nativeDocumentScreenshotHost === 'function' && nativeDocumentScreenshotHost()
            ? { native_document_screenshot: nativeDocumentScreenshotHost() }
            : {}),
          ...(!contentOwner && !turnIsBackground && typeof canvasEl !== 'undefined' && canvasEl && canvasEl.contentWindow
            ? { live_canvas: true }
            : {}),
          // REQ-PAP-402: Try again replaces the failed attempt it names.
          ...(turnSession.replacesFailure ? { replaces_failure: turnSession.replacesFailure } : {}),
          // REQ-PAP-423: Continue on a paused or stopped plan.
          ...(turnSession.continuePlan ? { continue_plan: true } : {}),
          ...(!contentOwner && !turnIsBackground && typeof activeVersionViewPayload === 'function' && activeVersionViewPayload()
            ? { active_version_view: activeVersionViewPayload() }
            : {}),
          ...(turnIsDelegated ? { delegated_handoff: true } : {}),
        }),
        signal: controller.signal,
      });
      if (selectedModel && selectedModel.local === false) {
        startHelperEvents(turnDocumentId, contentOwner);
      }
      console.log('[papyrus] chat response status', res.status, res.ok);
      const chatEtag = res.headers.get('ETag');
      if (chatEtag && !contentOwner) versionTokens.set(turnDocumentId, chatEtag);
      if (!res.ok) {
        const data = await res.json().catch(() => ({}));
        console.error('[papyrus] chat response not ok', data);
        if (res.status === 412) {
          throw new StaleDocumentError(data.message || t('statusmsg.changedElsewhere'));
        }
        if (res.status === 409 && data.error === 'model_unavailable') {
          void loadModels().catch(() => {});
          throw new Error(data.message || data.reason || t('modelPicker.unavailableChoice'));
        }
        throw new Error(data.message || data.error || ('HTTP ' + res.status));
      }
      if (turnProgress) {
        turnProgressTimer = setInterval(() => {
          const text = turnProgress.current(t);
          if (text) applyTurnActivity(text);
        }, 15000);
      }
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = '', painting = false, paintTimer = null, generating = false;
      if (ownsTurnView()) status(t('chatflow.preparingRequest'));
      while (true) {
        const { done, value } = await reader.read();
        if (done) { if (!completed) throw new Error(t('chatflow.interrupted')); break; }
        buf += decoder.decode(value, { stream: true });
        let nl;
        while ((nl = buf.indexOf('\n')) >= 0) {
          const line = buf.slice(0, nl).trim();
          buf = buf.slice(nl + 1);
          if (!line) continue;
          const ev = JSON.parse(line);
          if (ev.type === 'done') completed = true;
          if (ev.type === 'tool' && turnProgress) turnProgress.step();
          console.log('[papyrus] event', ev.type, ev);
          const label = turnEventLabel(ev, presentation, selectedModel);
          if (ev.type === 'tool' && (ev.name === 'plan_work' || ev.name === 'assign_helpers')) openResearchWait();
          else if (label || ['model_activity', 'reasoning_summary_delta', 'done', 'error'].includes(ev.type)) researchWait = null;
          DocumentWorkspace.reduceTurn(presentation, ev, label);
          if (ev.type === 'done' && ev.usage && !ev.usage_persisted) {
            viewState.usageNotes.push({ index: presentation.historyCount + 1, usage: ev.usage });
          }
          const full = presentation.full;
          pending = turnSession.liveTurn?.pending || pending;
          if (ev.type === 'plan' && !contentOwner) {
            planState = ev.plan;
            planLive = true;
            turnStatusOverride = () => (ownsTurnView() ? planActivity() : null);
            showPlan();
            continue;
          }
          if (label) setTurnComposerActivity(ev.type === 'tool' ? t('chatflow.working', { activity: toolLabel(ev.name).toLowerCase() }) : label);
          if (ev.type === 'model_route') { openAiExecutionStarted = true; openAiRoute = ev.route; }
          // REQ-PAP-286 / DET-PAP-281: an awaited decision may settle after
          // navigation. Its transport remains owner-addressed; UI does not.
          const eventPresentation = documentPresentation;
          const ownsEventView = () => ownsTurnView() && activeFingerprint === turnOwner.identityId
            && (contentOwner || documentPresentationIsCurrent(eventPresentation));
          if(ev.type==='library_open_request'){
            if(contentOwner?.navigationRequest)await contentOwner.navigationRequest(ev);
            continue;
          }
          // REQ-PAP-366: while the Library (My current work) is the view, the
          // current document's turn reports like any other background document.
          const visibleDocumentId = activeConversationBinding().kind === 'document' ? current && current.id : null;
          if (isBackgroundTurn || (contentOwner ? !ownsTurnView() : DocumentWorkspace.eventProjection(turnOwner, visibleDocumentId, false, false).surface === 'tab')) {
            updateTurnEntry( { activity: 'busy' });
            if (ev.type === 'phase') {
              const loading = ev.phase === 'loading';
              const routing = ev.phase === 'routing';
              const routingKey = selectedModel && selectedModel.family === 'gemini' ? 'gemini.routing' : selectedModel && selectedModel.family === 'anthropic'
                ? 'anthropic.routing' : 'openai.routing';
              const phaseLabel = loading ? t('chatflow.loadingModel') : routing ? t(routingKey) : t('chatflow.generating');
              applyTurnActivity(phaseLabel);
            } else if (ev.type === 'tool') {
              applyTurnActivity(t('chatflow.working', { activity: toolLabel(ev.name).toLowerCase() }));
            } else if (ev.type === 'source_consent_required') {
              const decision = await requestSymlinkConsent(ev);
              await api(turnApiBase + '/source-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
              setTurnMessage(decision === 'deny' ? t('consent.symlinkDeclined') : t('consent.symlinkApproved'));
            } else if (ev.type === 'file_upload_consent_required') {
              const decision = await requestFileUploadConsent(ev);
              await api(turnApiBase + '/model-upload-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
              setTurnMessage(decision === 'deny' ? t('consent.uploadDeclinedPending') : t('chatflow.uploadingApprovedPending'));
            } else if (ev.type === 'website_consent_required') {
              const approved = await askWebsiteBrowserConsent(t('website.consentDetail', { model: ev.model_label || ev.provider }));
              await api(turnApiBase + '/website-browser-consents/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision: approved ? 'chat' : 'deny' }) });
              setTurnMessage(approved ? t('consent.continuing') : t('website.declined'));
            } else if (ev.type === 'illustration_cloud_consent_required') {
              const decision = await requestIllustrationCloudConsent(ev);
              await api(turnApiBase + '/illustration-consent/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
              setTurnMessage(decision === 'deny' ? t('illustrations.declinedPending') : t('illustrations.approvedPending'));
            } else if (ev.type === 'illustration_progress') {
              const label = illustrationProgressLabel(ev);
              if (label) {
                setTurnMessage(label);
                applyTurnActivity(label);
              }
            } else if (ev.type === 'website_browser_request') {
              if (!isBackgroundTurn && !postNativeWebsiteBrowser({ type: 'request', request: ev.request })) throw new Error(t('website.nativeUnavailable'));
            } else if (ev.type === 'loop_limit_reached') {
              const setting = 'tool_loop.' + ev.setting + ': ' + ev.limit;
              const approved = await askLoopLimitApproval(t('chatflow.watchdogDetail', { setting, limit: ev.proposed_limit }));
              await api(turnApiBase + '/tool-loop-continuations/' + ev.request_id, { method: 'POST', body: JSON.stringify({ decision: approved ? 'increase' : 'stop' }) });
              setTurnMessage(approved ? t('consent.continuing') : t('chatflow.stoppingLoop'));
            } else if (ev.type === 'user_question_required') {
              turnSession.pendingQuestion = { requestId: ev.request_id, apiBase: turnApiBase, questions: ev.questions, draft: null, submitting: false, error: null };
              applyTurnActivity(t('chat.questions.waiting'));
              setTurnMessage(t('chat.questions.waiting'));
            } else if (ev.type === 'user_question_resolved') {
              turnSession.pendingQuestion = null;
              if (ev.exchange) presentation.records.push({ type: 'user_question_resolved', exchange: ev.exchange });
              applyTurnActivity(t('chat.questions.continuing'));
              setTurnMessage(t('chat.questions.continuing'));
            } else if (!isBackgroundTurn && ev.type === 'canvas_inspect_required') {
              requestInspection(ev);
            } else if (!isBackgroundTurn && ev.type === 'canvas_screenshot_required') {
              requestScreenshot(ev);
            } else if (['done'].includes(ev.type)) {
              terminalOutcome = { changed: Boolean(ev.changed) };
              const currentlyViewingTarget = isBackgroundTurn && activeConversationBinding().kind === 'document' && current && current.id === turnDocumentId;
              if (currentlyViewingTarget) {
                backgroundReloadIfOpen = true;
                updateTurnEntry({ ...(ev.changed ? { modified: true } : {}), activity: 'idle' });
              } else {
                updateTurnEntry({ ...(ev.changed ? { modified: true } : {}), activity: 'completed' });
              }
            } else if (ev.type === 'error') {
              const failure = new Error(ev.message);
              failure.papyrusCause = ev.cause;
              failure.papyrusRetryable = ev.retryable === true;
              failure.papyrusFailureTimestamp = ev.failure_timestamp || null;
              throw failure;
            }
            continue;
          }
          if (ev.type === 'phase') {
            // The backend knows whether the selected native model is already
            // resident. Only call it loading for a cold load/model switch.
            const loading = ev.phase === 'loading';
            const routing = ev.phase === 'routing';
            const routingKey = selectedModel && selectedModel.family === 'gemini' ? 'gemini.routing' : selectedModel && selectedModel.family === 'anthropic'
              ? 'anthropic.routing' : 'openai.routing';
            const label = loading ? t('chatflow.loadingModel')
              : routing ? t(routingKey) : t('chatflow.generating');
            if (loading) showModelLoadDialog(ev.model);
            else hideModelLoadDialog();
            setTurnComposerActivity(label);
            setMsgText(pending, 'assistant', label);
            status(loading ? t('chatflow.loadingModel')
              : routing ? t(routingKey) : t('chatflow.assistantWriting'));
            generating = !loading && !routing;
            continue;
          } else if (ev.type === 'model_route') {
            openAiExecutionStarted = true;
            openAiRoute = ev.route;
            routeMsg(ev.route, pending);
            continue;
          } else if (ev.type === 'model_activity') {
            if (!modelActivity) modelActivity = { since: Date.now() };
            modelActivity.activity = ev.activity;
            modelActivity.query = typeof ev.query === 'string' ? ev.query : null;
            showModelActivity();
            if (!modelActivityTimer) modelActivityTimer = setInterval(showModelActivity, 15000);
          } else if (ev.type === 'reasoning_summary_delta') {
            if (!ev.text) continue;
            if (uploadPendingLabel) {
              uploadPendingLabel = false;
              if (!modelActivity) setTurnComposerActivity(t('activity.thinking'));
            }
            // REQ-PAP-047 / DET-PAP-016 4a1: provider-authorized summaries
            // are transient progress only. They never enter `full`, which is
            // the answer/document accumulator and eventual durable outcome.
            const summaryText = presentation.answerVisible ? null : presentation.summary;
            if (summaryText !== null) {
              setMsgText(pending, 'assistant', summaryText);
              status(t('chatflow.assistantWriting'));
              chatFollow.stick();
            }
          } else if (ev.type === 'delta') {
            if (!ev.text) continue;
            if (!generating || uploadPendingLabel) {
              const wasGenerating = generating;
              generating = true;
              uploadPendingLabel = false;
              setTurnComposerActivity(t('chatflow.generating'));
              if (!wasGenerating) setMsgText(pending, 'assistant', t('chatflow.generating'));
              status(t('chatflow.assistantWriting'));
            }
            const s = contentOwner ? -1 : full.indexOf(DOC_OPEN);
            if (s >= 0) {
              painting = true;
              let painted = full.slice(s + DOC_OPEN.length);
              const e = painted.indexOf(DOC_CLOSE);
              painted = e >= 0 ? painted.slice(0, e) : trimPartialClose(painted);
              if (painted !== currentBody) markDocumentModified(painted);
              currentBody = painted;
              if (!paintTimer) paintTimer = setTimeout(() => {
                paintTimer = null;
                // DET-PAP-281: even a same-byte repaint would reload B's
                // iframe and lose its live scroll/script state after switching.
                if (ownsEventView()) renderCanvas(true);
              }, 150);
            } else {
              setMsgText(pending, 'assistant', full);
              chatFollow.stick();
            }
          } else if (ev.type === 'skill') {
            // A skill was applied this turn (REQ-PAP-042).
            status(t('chatflow.usingSkill', { name: ev.name }));
            setTurnMessage(t('chatflow.skillPending', { name: ev.name }));
          } else if (ev.type === 'tool') {
            // Tool-loop activity (REQ-PAP-047): say what we're doing + progress.
            // REQ-PAP-247: text streamed before an application tool call is a
            // provisional draft, not part of the final answer.
            uploadPendingLabel = false;
            stopModelActivity();
            setTurnMessage(presentation.text);
            status(t('chatflow.working', { activity: toolLabel(ev.name).toLowerCase() }));
            chatFollow.stick();
            if (ev.name === 'assign_helpers' || ev.name === 'plan_work') {
              startHelperEvents(turnDocumentId, contentOwner);
              turnSession.showResearchActivity();
            }
          } else if (ev.type === 'source_access') {
            sourceAccessMsg(ev.access, pending);
          } else if (ev.type === 'model_file_upload') {
            modelUploadMsg(ev.upload, pending);
            // A turn/chat-scoped approval can make this event arrive without a
            // preceding consent prompt. Never leave an earlier prompt's label
            // behind while an approved file is already being transmitted.
            if (ev.upload && ev.upload.status === 'sending') {
              // DET-PAP-102: nothing is uploaded to a model running inside
              // Papyrus, so the transmission wording is not reused for it.
              uploadPendingLabel = true;
              const local = !!ev.upload.local;
              setTurnMessage(t(local ? 'chatflow.localHandoffPending' : 'chatflow.uploadingApprovedPending'));
              setTurnComposerActivity(t(local ? 'chatflow.localHandoffLabel' : 'chatflow.uploadingApprovedLabel'));
              status(t(local ? 'chatflow.workingLocalHandoff' : 'chatflow.workingUploading'));
            } else if (uploadPendingLabel) {
              uploadPendingLabel = false;
              if (!modelActivity && !presentation.answerVisible && !presentation.summary) {
                setTurnComposerActivity(t('chatflow.generating'));
                setTurnMessage(t('chatflow.generating'));
                status(t('chatflow.assistantWriting'));
              }
            }
          } else if (ev.type === 'source_consent_required') {
            setTurnMessage(t('consent.waitingSymlink'));
            setTurnComposerActivity(t('consent.permissionRequired'));
            const decision = await requestSymlinkConsent(ev);
            await api(turnApiBase + '/source-consents/' + ev.request_id, {
              method: 'POST',
              body: JSON.stringify({ decision }),
            });
              setTurnMessage(decision === 'deny' ? t('consent.symlinkDeclined') : t('consent.symlinkApproved'));
            if (!ownsEventView()) continue;
            setTurnMessage(decision === 'deny' ? t('consent.symlinkDeclined') : t('consent.symlinkApproved'));
          } else if (ev.type === 'file_upload_consent_required') {
            setTurnMessage(t('consent.waitingUpload'));
            setTurnComposerActivity(t('consent.uploadPermissionRequired'));
            const decision = await requestFileUploadConsent(ev);
            await api(turnApiBase + '/model-upload-consents/' + ev.request_id, {
              method: 'POST', body: JSON.stringify({ decision }),
            });
              setTurnMessage(decision === 'deny' ? t('consent.uploadDeclinedPending') : t('chatflow.uploadingApprovedPending'));
            if (!ownsEventView()) continue;
            if (decision === 'deny') {
              setTurnMessage(t('consent.uploadDeclinedPending'));
              setTurnComposerActivity(t('consent.continuing'));
              status(t('consent.uploadDeclinedStatus'));
            } else {
              setTurnMessage(t('chatflow.uploadingApprovedPending'));
              setTurnComposerActivity(t('chatflow.uploadingApprovedLabel'));
              status(t('chatflow.workingUploading'));
            }
          } else if (ev.type === 'website_consent_required') {
            setTurnMessage(t('website.waitingConsent'));
            setTurnComposerActivity(t('website.permissionRequired'));
            const approved = await appConfirm(
              t('website.consentDetail', { model: ev.model_label || ev.provider }),
              t('website.allowChat'),
              t('consent.deny'),
              'primary',
              false,
              t('website.consentTitle')
            );
            await api(turnApiBase + '/website-browser-consents/' + ev.request_id, {
              method: 'POST',
              body: JSON.stringify({ decision: approved ? 'chat' : 'deny' }),
            });
              setTurnMessage(approved ? t('consent.continuing') : t('website.declined'));
            if (!ownsEventView()) continue;
            setTurnMessage(approved ? t('consent.continuing') : t('website.declined'));
          } else if (ev.type === 'illustration_cloud_consent_required') {
            setTurnMessage(t('illustrations.waitingConsent'));
            setTurnComposerActivity(t('illustrations.permissionRequired'));
            const decision = await requestIllustrationCloudConsent(ev);
            await api(turnApiBase + '/illustration-consent/' + ev.request_id, {
              method: 'POST',
              body: JSON.stringify({ decision }),
            });
            setTurnMessage(decision === 'deny' ? t('illustrations.declinedPending') : t('illustrations.approvedPending'));
            if (!ownsEventView()) continue;
            if (decision === 'deny') {
              setTurnMessage(t('illustrations.declinedPending'));
              setTurnComposerActivity(t('consent.continuing'));
              status(t('illustrations.declinedStatus'));
            } else {
              setTurnMessage(t('illustrations.approvedPending'));
              setTurnComposerActivity(t('illustrations.progressGenerating'));
              status(t('illustrations.progressGenerating'));
            }
          } else if (ev.type === 'illustration_progress') {
            const label = illustrationProgressLabel(ev);
            setTurnComposerActivity(label || t('chatflow.generating'));
            if (label) setTurnMessage(label);
            if (!ownsEventView()) continue;
            setTurnComposerActivity(label || t('chatflow.generating'));
            if (label) {
              setTurnMessage(label);
              status(label);
            }
          } else if (ev.type === 'website_browser_request') {
            if (!postNativeWebsiteBrowser({ type: 'request', request: ev.request })) {
              throw new Error(t('website.nativeUnavailable'));
            }
            setTurnMessage(t('website.capturing'));
            setTurnComposerActivity(t('website.capturing'));
          } else if (ev.type === 'website_capture') {
            await websiteCaptureMsg(ev, pending);
          } else if (ev.type === 'provider_memory') {
            providerMemoryMsg(ev, pending);
          } else if (ev.type === 'loop_limit_reached') {
            // REQ-PAP-021 / issue #448: the original response future is
            // paused with all loop state still on its stack. Answer its
            // document-bound waiter; never create a replacement chat turn.
            setTurnMessage(t('chatflow.stoppingLoop'));
            setTurnComposerActivity(t('chatflow.stoppingLoopLabel'));
            const setting = 'tool_loop.' + ev.setting + ': ' + ev.limit;
            const approved = await appConfirm(
              t('chatflow.watchdogDetail', { setting, limit: ev.proposed_limit }),
              t('chatflow.continueHigherLimit'),
              t('chatflow.stopHere'),
              'danger-primary',
              false,
              t('chatflow.watchdogTitle')
            );
            await api(turnApiBase + '/tool-loop-continuations/' + ev.request_id, {
              method: 'POST',
              body: JSON.stringify({ decision: approved ? 'increase' : 'stop' }),
            });
              setTurnMessage(approved ? t('consent.continuing') : t('chatflow.stoppingLoop'));
            if (!ownsEventView()) continue;
            if (approved) {
              setTurnMessage(t('consent.continuing'));
              setTurnComposerActivity(t('consent.continuing'));
              status(t('consent.continuing'));
            }
          } else if (ev.type === 'loop_limit_increased') {
            setTurnMessage(t('consent.continuing'));
            setTurnComposerActivity(t('consent.continuing'));
          } else if (ev.type === 'user_question_required') {
            turnSession.pendingQuestion = { requestId: ev.request_id, apiBase: turnApiBase, questions: ev.questions, draft: null, submitting: false, error: null };
            setTurnMessage(t('chat.questions.waiting'));
            setTurnComposerActivity(t('chat.questions.waiting'));
            if (ownsEventView()) {
              if (typeof syncQuestionDock === 'function') syncQuestionDock();
              status(t('chat.questions.waiting'));
            }
          } else if (ev.type === 'user_question_resolved') {
            turnSession.pendingQuestion = null;
            if (ev.exchange) presentation.records.push({ type: 'user_question_resolved', exchange: ev.exchange });
            if (ownsEventView()) {
              if (typeof syncQuestionDock === 'function') syncQuestionDock();
              if (ev.exchange && typeof questionSummaryMsg === 'function') questionSummaryMsg(ev.exchange, pending);
              setTurnMessage(t('chat.questions.continuing'));
              setTurnComposerActivity(t('chat.questions.continuing'));
              status(t('chat.questions.continuing'));
            }
          } else if (ev.type === 'loop_watchdog') {
            // Decline/timeout finalized the safely preserved working copy.
            setTurnMessage(t('chatflow.stoppingLoop'));
            setTurnComposerActivity(t('chatflow.stoppingLoopLabel'));
            if (ev.reason === 'source_recovery') {
              status(t('chatflow.sourceRecoveryStopped'));
            } else {
              const setting = ev.setting ? 'tool_loop.' + ev.setting + ': ' + ev.limit : t('chatflow.configuredGuard');
              status(t('chatflow.watchdogStopped', { setting }));
            }
          } else if (ev.type === 'loop_interrupted') {
            // DD-132: the answer stopped on a fault after edits had landed.
            // The document keeps them, so this is a status rather than an
            // error; the provider's own words are diagnostics, not the
            // author's notice, and go to the console.
            status(t('chatflow.interrupted'), true);
            if (ev.fact) console.warn('[papyrus] answer interrupted:', ev.fact);
          } else if (ev.type === 'listening_prepared') {
            listeningPrepared = ownsEventView();
          } else if (ev.type === 'canvas_inspect_required') {
            requestInspection(ev);
          } else if (ev.type === 'canvas_screenshot_required') {
            requestScreenshot(ev);
          } else if (ev.type === 'canvas') {
            if (contentOwner) throw new Error('Unexpected document canvas event in a content conversation');
            // Tool-driven edit: repaint the live canvas with the new body. Keep
            // the self-styled badge in sync — an edit can add or remove the
            // imported <style>, so the badge must not lag until the turn ends.
            painting = true;
            if (ev.body_html !== currentBody) markDocumentModified(ev.body_html);
            currentBody = ev.body_html;
            renderCanvas(true);
            refreshSelfStyled();
          } else if (ev.type === 'library_items') {
            if (contentOwner && ownsEventView() && ev.presentation) {
              libraryItemsState = ev.presentation;
              contentOwner.onLibraryItems?.(ev);
              if (typeof contentOwner.renderLibraryItems === 'function') {
                const rendered = contentOwner.renderLibraryItems(ev.presentation);
                if (rendered) {
                  if (libraryItemsEntry && libraryItemsEntry.isConnected) {
                    libraryItemsEntry.replaceWith(rendered);
                  } else if (pending && pending.parentNode === chatlog) {
                    chatlog.insertBefore(rendered, pending);
                  } else {
                    chatlog.appendChild(rendered);
                  }
                  libraryItemsEntry = rendered;
                  chatFollow.stick();
                }
              }
            }
          } else if (ev.type === 'review_anchor_conflict') {
            if (pending && pending.isConnected) pending.remove();
            terminalOutcome = { changed: false, conflict: ev };
            await restoreCanvasOnly(turnDocumentId);
            status(t('review.conflictNeedsDecision'), true);
          } else if (ev.type === 'done') {
            turnSession.pendingQuestion = null;
            if (typeof syncQuestionDock === 'function') syncQuestionDock();
            if (planState) { planLive = false; showPlan(); }
            const followState = chatFollow.capture();
            // A trailing throttled streaming paint must not fire after the
            // committed render: it would repaint the same bytes, resetting
            // the canvas scroll and wiping the reveal emphasis the terminal
            // render just applied (DET-PAP-061).
            if (paintTimer) { clearTimeout(paintTimer); paintTimer = null; }
            pending.remove();
            // DD-064: a Papyrus-authored condition arrives as a stable code
            // (ev.notice) localized here; otherwise render the model's own reply,
            // with localized fallbacks for the empty-reply cases.
            const noticeText = noticeWording(ev.notice, '');
            const replyMessage = chatMsg('assistant', noticeText || ev.reply || (ev.changed ? t('chat.updated') : t('chat.noReply')));
            // REQ-PAP-402: an answer that stopped early after writing offers Continue.
            showTurnActions(replyMessage, PapyrusTurnRecovery.actions([
              { role: 'user', text: message }, { role: 'assistant', notice: ev.notice, plan: planState },
            ]), { contentOwner });
            if (!contentOwner && !ev.changed && !ev.created_version?.created) noChangeMsg();
            // Issue #1443 / REQ-PAP-369: the author renamed the document while
            // the turn ran, so the conversation's rename did not happen.
            if (!contentOwner && ev.rename_refused) chatMsg('assistant', t('chat.renameRefused'));
            // Issue #1533 / DET-PAP-409: the document's saved values could not be updated.
            if (!contentOwner && ev.state_refused) chatMsg('assistant', t('chat.stateRefused'));
            // Issue #2372 / REQ-PAP-470: the requested new document could not be created.
            if (!contentOwner && ev.create_document_refused) refusedNoticeKeys.push('chat.createDocumentRefused');
            if (!contentOwner && ev.created_document) createdDocumentHandoff = ev.created_document;
            // Issue #2431 / REQ-PAP-467: requested version could not be created.
            if (!contentOwner && ev.create_version_refused) refusedNoticeKeys.push('chat.createVersionRefused');
            // Issue #2380 / REQ-PAP-471: attached-source or open-document outcome.
            if (!contentOwner && ev.attach_source_refused) refusedNoticeKeys.push('chat.attachSourceRefused');
            if (!contentOwner && ev.open_document_refused) {
              const reasonKey = ev.open_document_refused_reason === 'busy'
                ? 'chat.openDocumentRefusedBusy'
                : ev.open_document_refused_reason === 'read_only'
                  ? 'chat.openDocumentRefusedReadOnly'
                  : 'chat.openDocumentRefused';
              refusedNoticeKeys.push(reasonKey);
            }
            if (!contentOwner && ev.opened_document) openedDocumentHandoff = ev.opened_document;
            if (contentOwner) {
              const finalItems = ev.library_items || libraryItemsState;
              if (finalItems && typeof contentOwner.renderLibraryItems === 'function') {
                if (ev.library_items && !libraryItemsState && ev.library_items.show_in_library !== false) {
                  contentOwner.onLibraryItems?.({
                    workspace_id: contentOwner.id,
                    binding_generation: contentOwner.requestFields?.().binding_generation,
                    presentation: ev.library_items,
                  });
                }
                const finalized = contentOwner.renderLibraryItems(finalItems);
                if (libraryItemsEntry && libraryItemsEntry.isConnected) libraryItemsEntry.remove();
                if (finalized) {
                  replyMessage.after(finalized);
                  libraryItemsEntry = finalized;
                }
                chatFollow.stick();
              }
              terminalOutcome = { changed: Boolean(ev.changed) };
              contentOwner.onContentResult?.(ev.workspace);
              status(ev.changed ? contentOwner.changedMessage() : contentOwner.unchangedMessage());
              if (listeningPrepared && ownsEventView()) prepareListeningCapture();
              contentCompletion = {followState,usage:ev.usage,usagePersisted:ev.usage_persisted};
              continue;
            }
            if (ev.changed) {
              terminalOutcome = { changed: true };
              current = { ...current, ...ev.meta };
              status(t('chat.documentUpdated'));
              // DET-PAP-061: hold the change set; renderCanvas's onload posts it
              // once the committed body is actually on screen.
              pendingReveal = ev.reveal || null;
            } else {
              terminalOutcome = { changed: false };
              status(ev.created_version?.created
                ? t('chat.versionCreated', { version: ev.created_version.version })
                : t('chatflow.noDocumentChange'));
              pendingReveal = null;
            }
            updateTurnEntry( { ...(ev.changed ? { modified: true } : {}), activity: 'idle' });
            // REQ-PAP-286 / DET-PAP-281: the reload itself starts a new
            // presentation; capture that ticket before awaiting its transport.
            let refreshTicket;
            const ownsTerminalView = () => current && current.id === turnDocumentId
              && activeFingerprint === turnOwner.identityId && documentPresentationIsCurrent(refreshTicket);
            const terminalOrigin=activeConversationBinding();
            try {
              const refresh = reviewAction ? openReceivedReview(reviewAction.envelope_id) : openDoc(turnDocumentId,{
                ownsOrigin:terminalOrigin.ownsView,
                onPresentationOwner:()=>{refreshTicket=documentPresentation;},
              });
              refreshTicket = documentPresentation;
              await refresh;
            } finally {
              if (ownsTerminalView()) {
                chatFollow.restore(followState, { newMessages: true });
                if (listeningPrepared) prepareListeningCapture();
              }
            }
            if (!ownsTerminalView()) {
              if (activeFingerprint === turnOwner.identityId) updateTurnEntry( { activity: 'completed' });
              continue;
            }
            if (createdDocumentHandoff && activeConversationBinding().kind === 'document') {
              createdDocumentHandoffTicket = refreshTicket;
            }
            if (openedDocumentHandoff && activeConversationBinding().kind === 'document') {
              openedDocumentHandoffTicket = refreshTicket;
            }
            for (const key of refusedNoticeKeys) {
              chatMsg('assistant', t(key));
            }
            // REQ-PAP-273 / ST-PAP-217: the terminal event states whether
            // openDoc already rendered durable usage. Provider identity is not
            // a persistence capability.
            if (!ev.usage_persisted && !presentation.usageProjected) {
              const note = usageMsg(ev.usage);
              if (note) chatlog.appendChild(note);
            }
          } else if (ev.type === 'error') {
            // Rejected turns still carry known This answer / Document so far.
            // The live path does not reload history, so render from the event.
            const note = usageMsg(ev.usage);
            if (note) chatlog.appendChild(note);
            const failure = new Error(ev.message);
            failure.papyrusCause = ev.cause;
            failure.papyrusRetryable = ev.retryable === true;
            failure.papyrusFailureTimestamp = ev.failure_timestamp || null;
            throw failure;
          }
        }
      }
      }
    } catch (err) {
      turnSession.pendingQuestion = null;
      if (typeof syncQuestionDock === 'function') syncQuestionDock();
      completed = false;contentCompletion = null;
      console.error('[papyrus] sendChat error', err);
      pending = turnSession.liveTurn?.pending || pending;
      if (pending) pending.remove(); // includes a reply rebuilt after navigation

      const kind = PapyrusModelTurn.abortKind(err, { silentModelChange: !!turnSession.liveTurn?.silentModelChange });
      const visible = kind === 'stop' ? t('chat.notice.stopped')
        : PapyrusTransportFailure.classifyRequestFailure(err) === 'transport' ? t('error.unreachable') : err.message;
      backgroundErrorMessage = visible;
      presentation.terminal = { ...presentation.terminal, type: 'error', visible: kind === 'stop' ? visible : '⚠ ' + visible };
      if (kind === 'model-change') { viewState.turn = null; }
      else {
        // DET-PAP-404: the server stored this instruction and its failure, so
        // the next turn and a reload count them as stored history.
        if (err.papyrusFailureTimestamp) viewState.historyCount = presentation.historyCount + 2;
        const retry = kind !== 'stop' && openAiExecutionStarted && err.papyrusCause !== 'configuration'
          ? PapyrusOpenAiRouting.createRetry(selectedModel, openAiRoute, message) : null;
        if (retry) viewState.retry = { ticket: retry,
          key: selectedModel?.family === 'anthropic' ? 'anthropic.retryDeeper' : 'openai.retryDeeper',
          run: () => {
            if (!ownsTurnView() || currentModel !== turnModelId) retry.invalidate();
            const next = retry.consume(); viewState.retry = null; openAiRetryAction = null;
            if (next) sendChat(next.instruction, commentTarget, skill, originalRequest, next, reviewAction, contentOwner, turnOptions);
          } };
        if (ownsTurnView()) {
          const failureMessage = chatMsg('assistant', presentation.terminal.visible);
          renderConversationTurn(viewState, null);
          // REQ-PAP-402: a temporary failure offers Try again (the server
          // stored it as such; Stop and a model change never reach here).
          if (kind !== 'stop' && err.papyrusRetryable) {
            showTurnActions(failureMessage, PapyrusTurnRecovery.actions([
              { role: 'user', text: message },
              { role: 'assistant', retryable: true, timestamp: err.papyrusFailureTimestamp },
            ]), { commentTarget, skill, contentOwner });
          }
          // REQ-PAP-423: a stopped plan keeps its entry with the steps it
          // finished, and offers Continue at the next unfinished step.
          if (planState) {
            planLive = false;
            showPlan();
            if (kind === 'stop') {
              showTurnActions(failureMessage, PapyrusTurnRecovery.actions([
                { role: 'user', text: message }, { role: 'assistant', notice: 'stopped', plan: planState },
              ]), { contentOwner });
            }
          }
          status(visible, kind !== 'stop');
          if (!contentOwner && current) await restoreCanvasOnly(turnDocumentId).catch(() => {});
        }
      }
      if (kind === 'model-change' && !contentOwner) viewState.suppressNextStoppedHistory = true;
      updateTurnEntry({ activity: kind === 'stop' || kind === 'model-change' ? 'idle' : 'attention' });
    } finally {
      turnSession.pendingQuestion = null;
      stopModelActivity();
      if (turnProgressTimer) clearInterval(turnProgressTimer);
      turnProgressTimer = null;
      planLive = false;
      turnStatusOverride = null;
      // REQ-PAP-356 / ST-PAP-300: keep Send unavailable until the scoped
      // server Stop acknowledges release of the captured conversation owner.
      if (turnSession.stopAcknowledgement) await turnSession.stopAcknowledgement;
      // REQ-PAP-240 / DET-PAP-227: terminal cleanup also runs after provider
      // failure. Retire queued helper events before reading authoritative state;
      // preserve the error and reports without requiring a document reload.
      if (ownsTurnView() && activeFingerprint === turnOwner.identityId) {
        if (helperEventsController) helperEventsController.abort();
        helperEventsController = null;
        composePending = false;
        await restoreHelperJobs(contentOwner);
        if (ownsTurnView() && activeFingerprint === turnOwner.identityId && helpersWorking) {
          startHelperEvents(turnDocumentId, contentOwner).catch(() => {});
        }
      }
      // REQ-PAP-356 / UT-PAP-574: decide/save the captured owner's draft
      // while Send is still busy. A save rejection must not strand the turn
      // or replace an exception already unwinding through this finally.
      if (contentOwner?.settleDraft) {
        try { await contentOwner.settleDraft({...terminalOutcome,completed}); }
        catch (error) {
          draftSettlementError = error;
          if (ownsTurnView()) {
            try { status(error.message, true); } catch {}
          }
        }
      }
      // REQ-PAP-314 / UT-PAP-574: an opted-in owner settles its complete
      // view while its session still owns busy/action authority. A rejected
      // read reports failure but cannot strand cleanup or replace a draft error.
      if (contentOwner?.settleView && ownsTurnView()) {
        try { await contentOwner.settleView({...terminalOutcome,completed,dispatched:Boolean(turnSession.liveTurn)}); }
        catch (error) {
          if (ownsTurnView()) { try { status(error.message, true); } catch {} }
        }
      }
      // Stop may have been requested while the terminal view was loading.
      if (turnSession.stopAcknowledgement) await turnSession.stopAcknowledgement;
      if (!contentOwner) postNativeWebsiteBrowser({ type: 'teardown', document_id: turnDocumentId });
      if (contentOwner) {
        if (contentTurnSession === turnSession) contentTurnSession = null;
      } else if (documentTurns.get(turnRegistryKey) === turnSession) {
        documentTurns.delete(turnRegistryKey);
      }
      finishTurnSession();
      if (typeof notifyEntryFollowIdle === 'function') notifyEntryFollowIdle();
      renderDocumentTabs();
      // Exact pre-turn header first, before anything here can throw;
      // setDocEnabled/loadModels below then recompute their own controls for
      // the current document (DET-PAP-092 3).
      reconcileTurnComposer();
      if (selectedTurnActive()) lockHeader();
      else unlockHeader();
      if (current && !contentOwner) updateHeader({ title: current.title });
      if (ownsTurnView()) hideModelLoadDialog();
      if (selectedTurnActive() || helpersWorking) {
        setChatEnabled(false);
        updateChatComposer({ busy: selectedComposerBusy(), disabled: false });
      } else {
        setChatEnabled(true);
      }
      reconcileTurnComposer();
      if (!helpersWorking && !selectedTurnActive()) setComposerActivity(null);
      if (current && !contentOwner) setDocEnabled(!selectedTurnActive());
      if (contentOwner && ownsTurnView()) {
        if (contentCompletion) {
          await contentOwner.refresh().catch(() => {});
          if (ownsTurnView()) {
            chatFollow.restore(contentCompletion.followState, {newMessages:true});
            if (!contentCompletion.usagePersisted) {const note=usageMsg(contentCompletion.usage);if(note)chatlog.appendChild(note);}
          }
        } else await contentOwner.refreshContent().catch(() => {});
      }
      await loadModels().catch(() => {});
      if (restoreComposerAfterTurn && ownsTurnView()) {
        const active = document.activeElement;
        const meaningful = active && active !== document.body && active !== document.documentElement
          && active !== el('chatpane')
          && active.matches('a[href], button, input, textarea, select, [contenteditable="true"], [tabindex]:not([tabindex="-1"])');
        if (!meaningful) el('chatinput').focus();
      }
      if (isBackgroundTurn) {
        backgroundTarget.onSettled?.({
          ok: completed,
          changed: terminalOutcome.changed,
          error: completed ? null : backgroundErrorMessage,
        });
      }
    }
    if (draftSettlementError) throw draftSettlementError;
    if (admissionRefused) return;
    if (backgroundReloadIfOpen && current && current.id === turnDocumentId && activeConversationBinding().kind === 'document') {
      await openDoc(turnDocumentId);
    }
    const buildOwnsHandoffOrigin = ticket => () =>
      activeFingerprint === turnOwner.identityId &&
      activeConversationBinding().kind === 'document' &&
      Boolean(current && current.id === turnDocumentId) &&
      documentPresentationIsCurrent(ticket) &&
      !(typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) &&
      !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen()) &&
      !(typeof settingsVisible !== 'undefined' && settingsVisible) &&
      !(typeof peopleVisible !== 'undefined' && peopleVisible) &&
      !(typeof sharingVisible !== 'undefined' && sharingVisible) &&
      !(typeof storeVisible !== 'undefined' && storeVisible);
    // Issue #2372 / REQ-PAP-470 / DET-PAP-494: after the originating turn has
    // left documentTurns and restored header/composer state, open the newly
    // created document and start its conversation on the injected prompt —
    // only while the author is still viewing the originating document.
    if (completed && !contentOwner && createdDocumentHandoff && createdDocumentHandoffTicket != null) {
      const originOk = buildOwnsHandoffOrigin(createdDocumentHandoffTicket);
      const ownsHandoffOrigin = () => originOk() && documentSwitchAllowed(createdDocumentHandoff.document_id);
      if (ownsHandoffOrigin() && createdDocumentHandoff.kind === 'document' && createdDocumentHandoff.identity_ref === activeFingerprint) {
        const opened = await openDoc(createdDocumentHandoff.document_id, { ownsOrigin: ownsHandoffOrigin });
        const request = opened
          ? DocumentWorkspace.createdDocumentHandoff(createdDocumentHandoff, {
              identity: activeFingerprint,
              current: Boolean(
                current &&
                current.id === createdDocumentHandoff.document_id &&
                activeConversationBinding().kind === 'document' &&
                !(typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) &&
                !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen())
              ),
            })
          : null;
        if (request) await sendChat(request, null, null, null, null, null, null, null, null, null, { delegatedHandoff: true });
      }
    }
    // Issue #2380 / REQ-PAP-471 / DET-PAP-495: handle foreground ("open") and
    // delegated concurrent ("background") existing-document handoffs after the
    // originating turn has cleanly settled.
    if (completed && !contentOwner && openedDocumentHandoff && openedDocumentHandoffTicket != null) {
      const originOk = buildOwnsHandoffOrigin(openedDocumentHandoffTicket);
      if (openedDocumentHandoff.mode === 'background') {
        const handoff = DocumentWorkspace.existingDocumentHandoff(openedDocumentHandoff, {
          identity: activeFingerprint,
          current: originOk(),
        });
        if (handoff && originOk()) {
          const targetKey = documentTurnKey(activeFingerprint, handoff.documentId);
          if (documentTurns.has(targetKey)) {
            chatMsg('assistant', t('chat.openDocumentRefusedBusy'));
          } else {
            const originDocId = turnDocumentId;
            const originKey = documentTurnKey(activeFingerprint, originDocId);
            const existingList = backgroundHandoffsByOrigin.get(originKey) || [];
            const prior = existingList.filter(r => r.targetId === handoff.documentId);
            for (const r of prior) {
              if (r.cardEl && r.cardEl.isConnected) r.cardEl.remove();
            }
            const nextList = existingList.filter(r => r.targetId !== handoff.documentId);
            const record = {
              targetId: handoff.documentId,
              title: handoff.title,
              status: 'working',
              step: '',
              error: '',
              cardEl: null,
              progressEl: null,
            };
            nextList.push(record);
            backgroundHandoffsByOrigin.set(originKey, nextList);
            renderBackgroundHandoffs(originDocId);
            chatFollow.stick();
            void sendChat(handoff.request, null, null, null, null, null, null, null, null, null, {
              delegatedHandoff: true,
              backgroundTarget: {
                documentId: handoff.documentId,
                identityId: activeFingerprint,
                title: handoff.title,
                onActivity: step => {
                  record.step = step || '';
                  if (record.status !== 'working') return;
                  const nextLabel = record.step
                    ? t('chat.backgroundWorkingStep', { title: record.title, step: record.step })
                    : t('chat.backgroundWorking', { title: record.title });
                  if (record.progressEl && record.progressEl.isConnected) {
                    if (!Signal.progress.update(record.progressEl, { variant: 'live', label: nextLabel })) {
                      const replacement = Signal.progress({ document, variant: 'live', label: nextLabel });
                      record.progressEl.replaceWith(replacement);
                      record.progressEl = replacement;
                    }
                  } else {
                    renderBackgroundHandoffs(originDocId);
                  }
                },
                onSettled: outcome => {
                  record.status = outcome?.ok ? 'done' : 'failed';
                  record.error = outcome?.error || '';
                  if (record.cardEl && record.cardEl.isConnected) {
                    const statusSpan = document.createElement('span');
                    statusSpan.setAttribute('data-background-handoff-status', record.status === 'done' ? 'done' : 'failed');
                    statusSpan.textContent = record.status === 'done'
                      ? t('chat.backgroundDone', { title: record.title })
                      : t('chat.backgroundFailed', { title: record.title, message: record.error || t('chat.openDocumentRefused') });
                    if (record.progressEl && record.progressEl.isConnected) record.progressEl.replaceWith(statusSpan);
                    else record.cardEl.prepend(statusSpan);
                    record.progressEl = null;
                  } else {
                    renderBackgroundHandoffs(originDocId);
                    chatFollow.stick();
                  }
                },
              },
            });
          }
        }
      } else {
        const ownsHandoffOrigin = () => originOk() && documentSwitchAllowed(openedDocumentHandoff.document_id);
        if (ownsHandoffOrigin() && openedDocumentHandoff.kind === 'document' && openedDocumentHandoff.identity_ref === activeFingerprint) {
          const opened = await openDoc(openedDocumentHandoff.document_id, { ownsOrigin: ownsHandoffOrigin });
          const handoff = opened
            ? DocumentWorkspace.existingDocumentHandoff(openedDocumentHandoff, {
                identity: activeFingerprint,
                current: Boolean(
                  current &&
                  current.id === openedDocumentHandoff.document_id &&
                  activeConversationBinding().kind === 'document' &&
                  !(typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) &&
                  !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen())
                ),
              })
            : null;
          if (handoff?.request) {
            await sendChat(handoff.request, null, null, null, null, null, null, null, null, null, { delegatedHandoff: true });
          }
        }
      }
    }
    return {...terminalOutcome,completed};
  }

  // Submitting the dialog: it sends to the open document, Style or the Library.
  // Issue #1191: documents start from the Library, so with nothing open
  // there is no conversation to send to and the draft stays where it is.
  async function submitComposer(message) {
    if (typeof documentPresentationPending !== 'undefined' && documentPresentationPending) return;
    if (typeof designWorkspaceEntering === 'function' && designWorkspaceEntering()) return;
    if (dictationLive) abortDictation(); // the message is what the author sees
    const controllerPayload = typeof mainRichComposer !== 'undefined' && mainRichComposer && message == null
      ? mainRichComposer.getPayload()
      : null;
    message = String(controllerPayload ? controllerPayload.message : (message == null ? chatinput.value : message)).trim();
    const mentionsList = controllerPayload
      ? controllerPayload.mentions
      : (typeof Mentions !== 'undefined' && Mentions ? Mentions.mentionedSources(chatinput).filter(Boolean) : []);
    const pillSkills = controllerPayload
      ? controllerPayload.skills
      : (typeof Mentions !== 'undefined' && Mentions && typeof Mentions.invokedSkills === 'function' ? Mentions.invokedSkills(chatinput) : []);
    const fallbackSkill = !pillSkills.length && message ? conversationSkillRequest(message).skill : null;
    const activeSkills = pillSkills.length ? pillSkills : (fallbackSkill ? [fallbackSkill] : []);
    const primarySkill = activeSkills[0] || null;
    const richOptions = { skills: activeSkills, mentions: mentionsList };
    if (typeof designWorkspaceOpen === 'function' && designWorkspaceOpen()) { if (message) {hideSkillPicker();await sendDesignChat(message,null,null,primarySkill,richOptions);} return; }
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible){if(message){hideSkillPicker();if(typeof hideReferencePicker==='function')hideReferencePicker();await sendLibraryChat(message,primarySkill,richOptions);}return;}
    console.log('[papyrus] chatform submit', { message, streaming, current: current && current.id });
    if (!message || !current || selectedTurnActive() || helpersWorking) {
      console.warn('[papyrus] submit ignored', { emptyMessage: !message, streaming, helpersWorking });
      return;
    }
    if (!selectedModelIsAvailable()) {
      status(t('load.labelKeyMissing', { label: currentModel || '' }), true);
      return;
    }
    // REQ-PAP-361 / DET-PAP-354: settlement may refuse or outlive this view.
    // Keep the original rich slash/mention draft until admission, and never
    // clear a replacement owner's input or typing that superseded this send.
    const submittedView = activeConversationBinding();
    const submittedHtml = chatinput.innerHTML;
    let superseded = false;
    const markSuperseded = () => { superseded = true; };
    chatinput.addEventListener('input', markSuperseded);
    const clearSubmittedDraft = () => {
      chatinput.removeEventListener('input', markSuperseded);
      if (!superseded && submittedView.ownsView() && chatinput.innerHTML === submittedHtml) chatinput.value = '';
    };
    hideSkillPicker();
    if (typeof hideReferencePicker === 'function') hideReferencePicker();
    try {
      await sendChat(message, null, primarySkill, null, null, null, null, null, clearSubmittedDraft, null, richOptions);
    } finally {
      chatinput.removeEventListener('input', markSuperseded);
    }
  }
  // REQ-PAP-405 / DET-PAP-409 (issue #1533): the document's own script
  // hands the reader's request to this document's conversation. It is sent
  // as the reader's input without touching the composer or its draft, and
  // answers as soon as the turn starts.
  let documentSendPending = false;
  function documentInputRefusal(documentId, ownSend = false) {
    if (typeof documentPresentationPending !== 'undefined' && documentPresentationPending) return { sent: false, reason: 'not-sent' };
    if (typeof designWorkspaceOpen === 'function' && designWorkspaceOpen()) return { sent: false, reason: 'not-sent' };
    if (typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) return { sent: false, reason: 'not-sent' };
    if (typeof activeReceivedReview !== 'undefined' && activeReceivedReview) return { sent: false, reason: 'not-sent' };
    if (activeConversationBinding().kind !== 'document' || !current || current.id !== documentId) return { sent: false, reason: 'not-sent' };
    if ((documentSendPending && !ownSend) || selectedTurnActive() || helpersWorking) return { sent: false, reason: 'chat-busy' };
    if (!selectedModelIsAvailable()) return { sent: false, reason: 'no-model' };
    return null;
  }
  async function sendDocumentInput(documentId, text) {
    const refused = documentInputRefusal(documentId);
    if (refused) return refused;
    documentSendPending = true;
    try {
      // Issue #1641: the click that sends may also have saved the reader's
      // answer, and that save may still be on its way. Finish it first, so
      // the turn starts from the document that holds the answer and the
      // request carries the version that save produced; otherwise the
      // server refuses the turn as changed elsewhere.
      let saved = null;
      try { saved = await flushStateWrite(documentId); } catch (_) { saved = null; }
      if (!saved || saved.saved !== true) return { sent: false, reason: 'not-sent' };
      const changed = documentInputRefusal(documentId, true);
      if (changed) return changed;
      let admitted;
      const started = new Promise(resolve => { admitted = resolve; });
      const run = sendChat(text, null, null, null, null, null, null, null, () => admitted({ sent: true }));
      return await Promise.race([started, run.then(() => ({ sent: false, reason: 'not-sent' }), () => ({ sent: false, reason: 'not-sent' }))]);
    } finally {
      documentSendPending = false;
    }
  }
  chatHooks.submit = submitComposer;

  // REQ-PAP-448 / DET-PAP-472 (issue #1740): keep an open desktop document aligned
  // with a companion-started turn without interrupting local composer edits.
  const conversationFollowState = new Map();
  const handledCompanionApprovals = new Set();
  const companionLiveUi = {
    documentId: null,
    turnId: null,
    userEl: null,
    planEl: null,
    assistantEl: null,
    lastPlanKey: '',
    lastStreamText: '',
    lastReasoning: '',
    lastStepLabel: '',
  };
  let conversationFollowTimer = null;
  let conversationFollowInFlight = false;
  let conversationFollowQueued = false;

  function syncRemoteModelChoice(documentId, rawChoice) {
    if (!documentId || !current || current.id !== documentId || current.immutable) return false;
    if (selectedTurnActive() || contentTurnSession) return false;
    const owner = activeConversationBinding();
    if (owner.kind !== 'document' || owner.id !== documentId) return false;
    const remote = DocumentWorkspace.cleanChoice(rawChoice);
    if (!remote || !remote.model) return false;
    const local = DocumentWorkspace.cleanChoice(documentProfiles[documentId] || conversationChoice());
    const same = Boolean(
      local
      && local.model === remote.model
      && (local.route || null) === (remote.route || null)
      && (local.thinking || null) === (remote.thinking || null)
    );
    if (same) return false;
    documentProfiles[documentId] = remote;
    if (typeof applyCurrentChoice === 'function') {
      void applyCurrentChoice(remote, { explicit: false });
    } else if (typeof syncDialogModelPicker === 'function') {
      syncDialogModelPicker();
    }
    return true;
  }

  function clearCompanionLiveUi() {
    if (chatlog) {
      for (const node of chatlog.querySelectorAll('[data-companion-live]')) node.remove();
    }
    companionLiveUi.documentId = null;
    companionLiveUi.turnId = null;
    companionLiveUi.userEl = null;
    companionLiveUi.planEl = null;
    companionLiveUi.assistantEl = null;
    companionLiveUi.lastPlanKey = '';
    companionLiveUi.lastStreamText = '';
    companionLiveUi.lastReasoning = '';
    companionLiveUi.lastStepLabel = '';
  }

  function renderCompanionLiveUi(documentId, live) {
    if (!chatlog || !live || !current || current.id !== documentId) return;
    if (activeConversationBinding().kind !== 'document') return;
    if (companionLiveUi.documentId !== documentId || companionLiveUi.turnId !== live.turn_id) {
      clearCompanionLiveUi();
      companionLiveUi.documentId = documentId;
      companionLiveUi.turnId = live.turn_id || null;
    }
    if (live.user_message && (!companionLiveUi.userEl || !companionLiveUi.userEl.isConnected)) {
      const existingUsers = chatlog.querySelectorAll('.msg.user:not([data-companion-live])');
      const tailUser = existingUsers.length ? existingUsers[existingUsers.length - 1] : null;
      if (!tailUser || (tailUser.dataset.rawText ?? tailUser.textContent) !== live.user_message) {
        const userEl = chatMsg('user', live.user_message, false);
        userEl.dataset.companionLive = 'user';
        companionLiveUi.userEl = userEl;
      }
    }
    if (live.plan && typeof PapyrusDeliveryPlan === 'object' && PapyrusDeliveryPlan) {
      const planKey = JSON.stringify(live.plan);
      if (planKey !== companionLiveUi.lastPlanKey || !companionLiveUi.planEl || !companionLiveUi.planEl.isConnected) {
        const nextPlan = PapyrusDeliveryPlan.render(
          PapyrusDeliveryPlan.project(live.plan, { live: true, t }),
          { document, Signal, t },
        );
        nextPlan.dataset.companionLive = 'plan';
        if (companionLiveUi.planEl && companionLiveUi.planEl.isConnected) {
          companionLiveUi.planEl.replaceWith(nextPlan);
        } else if (companionLiveUi.assistantEl && companionLiveUi.assistantEl.isConnected) {
          chatlog.insertBefore(nextPlan, companionLiveUi.assistantEl);
        } else {
          chatlog.appendChild(nextPlan);
        }
        companionLiveUi.planEl = nextPlan;
        companionLiveUi.lastPlanKey = planKey;
      }
    }
    if (!companionLiveUi.assistantEl || !companionLiveUi.assistantEl.isConnected) {
      const assistantEl = document.createElement('div');
      assistantEl.className = 'msg assistant pending';
      assistantEl.dataset.companionLive = 'assistant';
      chatlog.appendChild(assistantEl);
      companionLiveUi.assistantEl = assistantEl;
    }
    const streamText = typeof live.streaming_text === 'string' ? live.streaming_text : '';
    const reasoning = typeof live.reasoning_summary === 'string' ? live.reasoning_summary : '';
    const stepLabel = typeof live.step_label === 'string' ? live.step_label : '';
    if (streamText) {
      if (companionLiveUi.lastStreamText !== streamText || companionLiveUi.assistantEl.classList.contains('pending')) {
        companionLiveUi.assistantEl.classList.remove('pending');
        setMsgText(companionLiveUi.assistantEl, 'assistant', streamText);
        companionLiveUi.lastStreamText = streamText;
        companionLiveUi.lastReasoning = '';
      }
    } else if (reasoning) {
      if (companionLiveUi.lastReasoning !== reasoning || companionLiveUi.assistantEl.classList.contains('pending')) {
        companionLiveUi.assistantEl.classList.remove('pending');
        setMsgText(companionLiveUi.assistantEl, 'assistant', reasoning);
        companionLiveUi.lastReasoning = reasoning;
      }
    } else if (!companionLiveUi.lastStreamText && !companionLiveUi.lastReasoning) {
      const pendingText = stepLabel || t('chat.preparing');
      if (companionLiveUi.lastStepLabel !== pendingText) {
        companionLiveUi.assistantEl.classList.add('pending');
        setMsgText(companionLiveUi.assistantEl, 'assistant', pendingText);
        companionLiveUi.lastStepLabel = pendingText;
      }
    }
    chatFollow.stick();
    setComposerActivity(stepLabel || t('chat.preparing'));
    if (stepLabel) status(stepLabel);
  }

  let documentEventStream = null;
  function documentEventStreamConnected(documentId = current && current.id) {
    return Boolean(documentEventStream && documentEventStream.connected && (!documentId || documentEventStream.documentId === documentId));
  }
  function stopDocumentEventStream() {
    if (!documentEventStream) return;
    if (documentEventStream.retryTimer) clearTimeout(documentEventStream.retryTimer);
    documentEventStream.stopped = true;
    documentEventStream.connected = false;
    documentEventStream.controller?.abort();
    documentEventStream = null;
  }
  function startDocumentEventStream(documentId = current && current.id) {
    stopDocumentEventStream();
    if (!documentId || typeof token !== 'string' || !token || document.hidden) return;
    const state = {
      documentId,
      connected: false,
      stopped: false,
      controller: null,
      retryTimer: null,
      backoffMs: 500,
      knownSha256: null,
    };
    documentEventStream = state;

    const handleFrame = frame => {
      if (!frame || typeof frame !== 'object' || state.stopped || documentEventStream !== state) return;
      if (!current || current.id !== documentId) return;
      if (frame.type === 'ready') {
        state.connected = true;
        state.backoffMs = 500;
        if (typeof frame.sha256 === 'string') state.knownSha256 = frame.sha256;
        if (frame.model_choice) syncRemoteModelChoice(documentId, frame.model_choice);
        return;
      }
      if (frame.type === 'ping') return;
      if (frame.type === 'resync') {
        if (typeof pollEntryFollow === 'function') void pollEntryFollow(documentId);
        void pollConversationFollow(documentId);
        if (typeof refreshSources === 'function') void refreshSources(undefined, { onlyIfChanged: true });
        if (!selectedTurnActive() && !contentTurnSession) void restoreCanvasOnly(documentId).catch(() => {});
        return;
      }
      if (frame.type !== 'event') return;
      if (frame.kind === 'conversation_updated') {
        void pollConversationFollow(documentId);
        if (typeof refreshSources === 'function') void refreshSources(undefined, { onlyIfChanged: true });
        return;
      }
      if (frame.kind === 'state_changed') {
        if (typeof pollEntryFollow === 'function') void pollEntryFollow(documentId);
        return;
      }
      if (frame.kind === 'document_changed') {
        const inlineBusy = Boolean(typeof inlineSession !== 'undefined' && inlineSession && inlineSession.documentId === documentId && (inlineSession.dirty || inlineSession.pending));
        if (selectedTurnActive() || contentTurnSession || inlineBusy || document.querySelector('dialog[open]')) return;
        if (typeof frame.sha256 === 'string' && state.knownSha256 && frame.sha256 === state.knownSha256) return;
        if (typeof frame.sha256 === 'string') state.knownSha256 = frame.sha256;
        void restoreCanvasOnly(documentId).catch(() => {});
      }
    };

    const connectLoop = async () => {
      if (state.stopped || documentEventStream !== state || document.hidden || !current || current.id !== documentId || typeof token !== 'string' || !token) return;
      const controller = new AbortController();
      state.controller = controller;
      try {
        const res = await fetch('/api/documents/' + documentId + '/events', {
          headers: { Authorization: 'Bearer ' + token },
          signal: controller.signal,
        });
        if (!res.ok || !res.body) throw new Error('event stream unavailable');
        state.connected = true;
        state.backoffMs = 500;
        const reader = res.body.getReader();
        const decoder = new TextDecoder();
        let buffer = '';
        while (!state.stopped && documentEventStream === state) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });
          let nl;
          while ((nl = buffer.indexOf('\n')) >= 0) {
            const line = buffer.slice(0, nl).trim();
            buffer = buffer.slice(nl + 1);
            if (!line) continue;
            try { handleFrame(JSON.parse(line)); } catch (_) {}
          }
        }
      } catch (_) {
      } finally {
        state.connected = false;
        state.controller = null;
        if (!state.stopped && documentEventStream === state && !document.hidden && current && current.id === documentId) {
          const wait = state.backoffMs;
          state.backoffMs = Math.min(5000, state.backoffMs * 2);
          state.retryTimer = setTimeout(() => { state.retryTimer = null; void connectLoop(); }, wait);
        }
      }
    };
    void connectLoop();
  }

  function scheduleConversationFollow(delayMs) {
    if (conversationFollowTimer) {
      clearTimeout(conversationFollowTimer);
      conversationFollowTimer = null;
    }
    if (typeof token !== 'string' || !token || document.hidden) return;
    const docId = current && current.id;
    const entry = docId ? conversationFollowState.get(docId) : null;
    if (documentEventStreamConnected(docId) && !(entry && entry.active)) return;
    conversationFollowTimer = setTimeout(() => {
      conversationFollowTimer = null;
      void pollConversationFollow();
    }, delayMs);
  }

  async function askWebsiteBrowserConsent(detail) {
    return appConfirm(detail, t('website.allowChat'), t('consent.deny'), 'primary', false, t('website.consentTitle'));
  }
  async function askLoopLimitApproval(detail) {
    return appConfirm(detail, t('chatflow.continueHigherLimit'), t('chatflow.stopHere'), 'danger-primary', false, t('chatflow.watchdogTitle'));
  }
  async function handleCompanionApproval(documentId, wait) {
    if (!wait || !wait.request_id || handledCompanionApprovals.has(wait.request_id)) return;
    handledCompanionApprovals.add(wait.request_id);
    const base = '/documents/' + documentId;
    try {
      if (wait.kind === 'website_consent_required') {
        const approved = await askWebsiteBrowserConsent(wait.detail || wait.title);
        await api(base + '/website-browser-consents/' + wait.request_id, { method: 'POST', body: JSON.stringify({ decision: approved ? 'chat' : 'deny' }) });
      } else if (wait.kind === 'loop_limit_reached') {
        const approved = await askLoopLimitApproval(wait.detail || wait.title);
        await api(base + '/tool-loop-continuations/' + wait.request_id, { method: 'POST', body: JSON.stringify({ decision: approved ? 'increase' : 'stop' }) });
      } else if (wait.kind === 'source_consent_required') {
        const decision = await requestSymlinkConsent(wait);
        await api(base + '/source-consents/' + wait.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
      } else if (wait.kind === 'file_upload_consent_required') {
        const decision = await requestFileUploadConsent(wait);
        await api(base + '/model-upload-consents/' + wait.request_id, { method: 'POST', body: JSON.stringify({ decision }) });
      }
    } catch (_) {}
  }
  async function pollConversationFollow(documentId = current && current.id) {
    if (conversationFollowInFlight) {
      conversationFollowQueued = true;
      return null;
    }
    conversationFollowInFlight = true;
    let nextDelay = 1000;
    try {
      const owner = activeConversationBinding();
      if (!documentId || !current || current.id !== documentId || current.immutable || owner.kind !== 'document') {
        if (companionLiveUi.documentId && companionLiveUi.documentId !== (current && current.id)) clearCompanionLiveUi();
        return null;
      }
      const data = await api('/documents/' + documentId + '/conversation-live').catch(() => null);
      if (!data || !current || current.id !== documentId) return null;
      if (data.model_choice) syncRemoteModelChoice(documentId, data.model_choice);
      const liveToken = typeof data.token === 'string' ? data.token : null;
      if (!liveToken) return null;
      const live = data.live || null;
      const state = conversationState(owner);
      const historyChanged = typeof data.history_count === 'number' && data.history_count !== state.historyCount;
      let entry = conversationFollowState.get(documentId);
      if (!entry) {
        entry = { token: liveToken, active: Boolean(live && live.active), wasLocal: false };
        conversationFollowState.set(documentId, entry);
        if (!entry.active && !historyChanged) return { status: 'baseline', token: liveToken };
      }
      const tokenChanged = liveToken !== entry.token;
      const wasActive = entry.active;
      const wasLocal = entry.wasLocal;
      entry.token = liveToken;
      entry.active = Boolean(live && live.active);
      if (selectedTurnActive() || contentTurnSession) {
        entry.wasLocal = true;
        clearCompanionLiveUi();
        return { status: 'local', token: liveToken };
      }
      if (entry.active) {
        entry.wasLocal = false;
        state.suppressNextStoppedHistory = false;
        renderCompanionLiveUi(documentId, live);
        if (live.waiting_approval) void handleCompanionApproval(documentId, live.waiting_approval);
        nextDelay = 300;
        return { status: 'active', token: liveToken };
      }
      entry.wasLocal = false;
      if (state.suppressNextStoppedHistory) {
        if (historyChanged) state.historyCount = data.history_count;
        return { status: 'suppressed', token: liveToken };
      }
      if (!wasLocal && (wasActive || tokenChanged || historyChanged)) {
        clearCompanionLiveUi();
        setComposerActivity(null);
        await restoreCanvasOnly(documentId).catch(() => {});
        if (current && current.id === documentId) await loadHistory(documentId).catch(() => {});
        return { status: 'followed', token: liveToken };
      }
      return { status: 'unchanged', token: liveToken };
    } finally {
      conversationFollowInFlight = false;
      if (conversationFollowQueued && current && current.id && !current.immutable) {
        conversationFollowQueued = false;
        void pollConversationFollow(current.id);
      } else {
        conversationFollowQueued = false;
        scheduleConversationFollow(nextDelay);
      }
    }
  }
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      stopDocumentEventStream();
    } else if (current && current.id) {
      startDocumentEventStream(current.id);
      if (!current.immutable) void pollConversationFollow(current.id);
    }
  });
  window.addEventListener('focus', () => {
    if (current && current.id && !documentEventStreamConnected(current.id)) startDocumentEventStream(current.id);
    if (current && current.id && !current.immutable) void pollConversationFollow(current.id);
  });
  // Issue #2459 / REQ-PAP-359: after macOS wake, tear down any half-open
  // loopback event stream and reconnect when viewing a document.
  window.addEventListener('papyrus-system-wake', () => {
    if (document.hidden || !current || !current.id) return;
    if (typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible) return;
    startDocumentEventStream(current.id);
    if (!current.immutable) void pollConversationFollow(current.id);
  });
  chatHooks.stop = () => {
    const turn = selectedDocumentTurn() || contentTurnSession;
    if (turn) turn.pendingQuestion = null;
    if (typeof syncQuestionDock === 'function') syncQuestionDock();
    const confirmation = el('confirm-overlay');
    if (confirmation && confirmation.open) el('confirm-cancel').click();
    if (currentAbort) currentAbort.abort();
    // REQ-PAP-047 / issue #1048: the server confirms Stop once the turn has
    // released its provider request; the acknowledgement gate keeps Send
    // unavailable until then, so an immediate retry is admitted. A failed
    // request leaves the abort above as the Stop, as before.
    const owner = activeConversationBinding();
    const serverStop = owner.apiBase
      ? fetch('/api' + owner.apiBase + '/chat/stop', { method: 'POST', headers: { Authorization: 'Bearer ' + token } }).catch(() => {})
      : Promise.resolve();
    const stopped = Promise.all([stopActiveHelpers(), serverStop]);
    if (turn) turn.stopAcknowledgement = stopped;
  };
  let composerAutoFormatting = false;
  chatinput.addEventListener('keydown', e => {
    if (e.defaultPrevented) return;
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      hideReferencePicker();
      hideSkillPicker();
      chatform.requestSubmit();
      return;
    }
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey) {
      const key = String(e.key || '').toLowerCase();
      if (key === 'b' || key === 'i') {
        e.preventDefault();
        if (typeof document.execCommand === 'function') {
          document.execCommand(key === 'b' ? 'bold' : 'italic', false, null);
          chatinput.dispatchEvent(new Event('input', { bubbles: true }));
        }
        return;
      }
    }
    if (!e.isComposing && typeof PapyrusMarkdown !== 'undefined' && typeof PapyrusMarkdown.handleComposerEditKey === 'function') {
      const sel = typeof window !== 'undefined' && typeof window.getSelection === 'function' ? window.getSelection() : null;
      let handled = false;
      withoutMentionSync(() => {
        handled = PapyrusMarkdown.handleComposerEditKey(chatinput, document, sel, e);
      });
      if (handled) {
        composerAutoFormatting = true;
        try {
          chatinput.dispatchEvent(new Event('input', { bubbles: true }));
        } finally {
          composerAutoFormatting = false;
        }
      }
    }
  });
  // A rich text field left with a stray <br> or wrapper after the last
  // character is erased is not `:empty`, so the drawn placeholder would stay
  // hidden over what looks like an empty composer. Clearing it when the
  // serialized text is empty is what keeps "empty" one state rather than two,
  // while preserving active auto-formatted structured blocks (issue #2179).
  chatinput.addEventListener('input', e => {
    if (!composerAutoFormatting && !e?.isComposing && !/^delete/i.test(e?.inputType || '')
      && typeof PapyrusMarkdown !== 'undefined' && typeof PapyrusMarkdown.applyComposerAutoFormat === 'function') {
      const sel = typeof window !== 'undefined' && typeof window.getSelection === 'function' ? window.getSelection() : null;
      let formatted = false;
      withoutMentionSync(() => {
        formatted = PapyrusMarkdown.applyComposerAutoFormat(chatinput, document, sel);
      });
      if (formatted) {
        composerAutoFormatting = true;
        try {
          chatinput.dispatchEvent(new Event('input', { bubbles: true }));
        } finally {
          composerAutoFormatting = false;
        }
        return;
      }
    }
    const hasStructuredBlock = Boolean(
      typeof chatinput.querySelector === 'function'
      && ['ul', 'ol', 'blockquote', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'pre', 'table'].some((t) => chatinput.querySelector(t))
    );
    if (!hasStructuredBlock && Mentions.needsEmptyNormalization(
      chatinput.value,
      chatinput.textContent,
      chatinput.querySelector('.' + Mentions.MENTION_CLASS) || chatinput.querySelector('.' + (Mentions.SKILL_CLASS || 'skill-command')),
      chatinput.firstChild,
    )) {
      withoutMentionSync(() => chatinput.replaceChildren());
    }
  });
