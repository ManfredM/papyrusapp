  // ---- Shared rich composer controller (REQ-PAP-042, REQ-PAP-153, REQ-PAP-460)
  // One controller for `/` multi-skill pills, `@` source references, keyboard
  // picker navigation, and cross-composer source lifecycle sync across
  // `#chatinput` and parent-hosted inline comment overlays.

  const richComposerControllers = new Set();
  const RICH_BLOCK_SET = new Set(['div', 'p', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'tr']);

  function richIsPill(node) {
    if (!Mentions) return false;
    return Mentions.isMention(node) || (typeof Mentions.isSkillCommand === 'function' && Mentions.isSkillCommand(node));
  }

  function richPlainValue(root) {
    if (!root || !Mentions) return '';
    return typeof Mentions.composerPlainText === 'function'
      ? Mentions.composerPlainText(root)
      : Mentions.composerText(root);
  }

  function richPointForOffset(root, offset) {
    let remaining = Math.max(0, offset);
    let emitted = 0;
    let lastWasNewline = false;
    let prevEmptyBlock = false;
    let point = null;
    const walk = (parent) => {
      const kids = Array.from((parent && parent.childNodes) || []);
      const parentTag = String((parent && parent.tagName) || '').toLowerCase();
      for (let idx = 0; idx < kids.length; idx++) {
        if (point) return;
        const child = kids[idx];
        if (richIsPill(child)) {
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
              && RICH_BLOCK_SET.has(parentTag)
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
          } else if (RICH_BLOCK_SET.has(tag)) {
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
    walk(root);
    return point;
  }

  function richSetRangePoint(root, range, point, isStart) {
    const set = isStart ? 'setStart' : 'setEnd';
    const setBefore = isStart ? 'setStartBefore' : 'setEndBefore';
    const setAfter = isStart ? 'setStartAfter' : 'setEndAfter';
    if (!point) {
      range.selectNodeContents(root);
      range.collapse(false);
      return false;
    }
    if (point.mode === 'text') range[set](point.node, point.offset);
    else if (point.mode === 'before') range[setBefore](point.node);
    else if (point.mode === 'after') range[setAfter](point.node);
    else if (point.mode === 'inside-start') range[set](point.node, 0);
    return true;
  }

  function richAllReferencedSources(excludeController = null) {
    const ids = new Set();
    if (!Mentions) return ids;
    for (const ctrl of richComposerControllers) {
      if (ctrl === excludeController || !ctrl.input || ctrl.input.isConnected === false) continue;
      for (const id of Mentions.mentionedSources(ctrl.input)) {
        if (id) ids.add(id);
      }
    }
    return ids;
  }

  function richRemoveMentionEverywhere(sourceId) {
    for (const ctrl of richComposerControllers) {
      if (typeof ctrl.removeMention === 'function') ctrl.removeMention(sourceId);
    }
  }

  function buildSkillPillElement(doc, name) {
    const pill = doc.createElement('span');
    pill.className = Mentions.SKILL_CLASS;
    pill.setAttribute('contenteditable', 'false');
    pill.setAttribute(Mentions.SKILL_ATTR, name);
    pill.textContent = '/' + name;
    return pill;
  }

  function buildMentionPillElement(doc, sourceId, title) {
    const pill = doc.createElement('span');
    pill.className = Mentions.MENTION_CLASS;
    pill.setAttribute('contenteditable', 'false');
    pill.setAttribute(Mentions.SOURCE_ATTR, sourceId);
    pill.textContent = '@' + title;
    return pill;
  }

  function installRichFieldAdapter(input, externalSync) {
    const doc = input.ownerDocument || document;
    const caret = () => {
      const selection = typeof window !== 'undefined' && window.getSelection ? window.getSelection() : null;
      if (!selection || !selection.rangeCount || !input.contains(selection.anchorNode)) {
        return richPlainValue(input).length;
      }
      try {
        const upto = selection.getRangeAt(0).cloneRange();
        upto.selectNodeContents(input);
        upto.setEnd(selection.getRangeAt(0).endContainer, selection.getRangeAt(0).endOffset);
        return richPlainValue(upto.cloneContents()).length;
      } catch (_) {
        return richPlainValue(input).length;
      }
    };
    const setCaret = (offset) => {
      const selection = typeof window !== 'undefined' && window.getSelection ? window.getSelection() : null;
      if (!selection) {
        if (typeof input.setSelectionRange === 'function' && input.setSelectionRange !== adapterSetSelectionRange) {
          input.setSelectionRange(offset);
        }
        return;
      }
      const range = doc.createRange();
      const point = richPointForOffset(input, offset);
      if (point) {
        richSetRangePoint(input, range, point, true);
        range.collapse(true);
      } else {
        range.selectNodeContents(input);
        range.collapse(false);
      }
      selection.removeAllRanges();
      selection.addRange(range);
    };
    const adapterSetSelectionRange = start => setCaret(start);
    const rangeForOffsets = (start, end) => {
      if (typeof doc.createRange !== 'function') return null;
      const startPoint = richPointForOffset(input, start);
      const endPoint = richPointForOffset(input, end);
      if (!startPoint) return null;
      const range = doc.createRange();
      richSetRangePoint(input, range, startPoint, true);
      if (endPoint) {
        richSetRangePoint(input, range, endPoint, false);
      } else {
        const tail = doc.createRange();
        tail.selectNodeContents(input);
        tail.collapse(false);
        range.setEnd(tail.endContainer, tail.endOffset);
      }
      return range;
    };
    const setValue = (text) => {
      externalSync(() => {
        input.replaceChildren();
        if (text) input.appendChild(doc.createTextNode(text));
      });
    };
    if (!Object.prototype.hasOwnProperty.call(input, 'value')) {
      Object.defineProperty(input, 'value', {
        get: () => Mentions.composerText(input),
        set: setValue,
        configurable: true,
      });
      Object.defineProperty(input, 'selectionStart', { get: caret, configurable: true });
      Object.defineProperty(input, 'selectionEnd', { get: caret, configurable: true });
      Object.defineProperty(input, 'placeholder', {
        get: () => input.getAttribute('placeholder') || '',
        set: value => input.setAttribute('placeholder', value == null ? '' : String(value)),
        configurable: true,
      });
      Object.defineProperty(input, 'disabled', {
        get: () => input.getAttribute('aria-disabled') === 'true',
        set: value => {
          input.setAttribute('aria-disabled', value ? 'true' : 'false');
          input.setAttribute('contenteditable', value ? 'false' : 'true');
          if (value) input.removeAttribute('tabindex');
          else input.setAttribute('tabindex', '0');
        },
        configurable: true,
      });
      input.setSelectionRange = adapterSetSelectionRange;
      input.setRangeText = (text, start, end) => {
        const range = rangeForOffsets(start, end);
        if (range) {
          range.deleteContents();
          if (text) range.insertNode(doc.createTextNode(text));
          setCaret(start + text.length);
          return;
        }
        const currentText = richPlainValue(input);
        setValue(currentText.slice(0, start) + text + currentText.slice(end));
        setCaret(start + text.length);
      };
    }
    return { caret, setCaret, rangeForOffsets, setValue };
  }

  function createRichComposerController(opts) {
    const input = opts?.input;
    const skillPicker = opts?.skillPicker;
    const referencePicker = opts?.referencePicker;
    const submitOnEnter = Boolean(opts?.submitOnEnter);
    const trackSessionSources = Boolean(opts?.trackSessionSources);
    const allowReferences = typeof opts?.allowReferences === 'function'
      ? opts.allowReferences
      : () => {
          const caps = typeof conversationComposerCapabilities === 'function' ? conversationComposerCapabilities() : {};
          return Boolean(caps.mentions ?? caps.context)
            && (typeof activeConversationBinding === 'function' && activeConversationBinding().editable);
        };
    const isLibraryWorkspaceOwner = () => typeof activeConversationBinding === 'function'
      && activeConversationBinding().kind === 'libraryWorkspace';
    const isMainComposer = Boolean(opts?.isMainComposer);
    if (!input) throw new Error('createRichComposerController requires input');

    const doc = input.ownerDocument || document;
    const optionPrefix = opts?.idPrefix || ('rich-' + Math.random().toString(36).slice(2, 8));
    let syncDepth = 0;
    let observer = null;
    const withoutSync = (action) => {
      if (isMainComposer && typeof withoutMentionSync === 'function') {
        withoutMentionSync(action);
        return;
      }
      syncDepth += 1;
      try {
        action();
      } finally {
        syncDepth -= 1;
        if (syncDepth === 0 && observer) observer.takeRecords();
      }
    };

    const adapter = installRichFieldAdapter(input, withoutSync);
    const sessionAttachedIds = new Set();

    let skillGeneration = 0;
    let activeSkillToken = null;
    let referenceEpoch = 0;
    let referenceQuery = null;
    let referenceRows = [];
    let referenceFolders = [];
    let referenceHasMore = false;
    let referenceNextOffset = 0;
    let referenceLoad = null;
    let referenceLoadGeneration = 0;
    let referenceMoving = false;
    let destroyed = false;

    const controller = {
      input,
      withoutSync,
      removeMention(sourceId) {
        withoutSync(() => {
          input.querySelectorAll('.' + Mentions.MENTION_CLASS).forEach(pill => {
            if (pill.getAttribute(Mentions.SOURCE_ATTR) === sourceId) pill.remove();
          });
        });
      },
      mentionedIds() {
        return Mentions.mentionedSources(input);
      },
      invokedSkills() {
        return typeof Mentions.invokedSkills === 'function' ? Mentions.invokedSkills(input) : [];
      },
      getPayload() {
        const message = Mentions.composerText(input);
        const pillSkills = controller.invokedSkills();
        const mentions = Mentions.mentionedSources(input).filter(Boolean);
        let fallbackSkill = null;
        if (!pillSkills.length && typeof conversationSkillRequest === 'function') {
          fallbackSkill = conversationSkillRequest(message)?.skill || null;
        }
        const skillsList = pillSkills.length ? pillSkills : (fallbackSkill ? [fallbackSkill] : []);
        return {
          message,
          skill: skillsList[0] || null,
          skills: skillsList,
          mentions,
        };
      },
      hasContent() {
        return Boolean(Mentions.composerText(input).trim());
      },
      focus() {
        input.focus();
      },
      clear() {
        withoutSync(() => {
          input.replaceChildren();
        });
        hideSkillPicker();
        hideReferencePicker();
      },
      hidePickers() {
        const closedSkill = skillPicker && !skillPicker.hidden;
        const closedRef = referencePicker && !referencePicker.hidden;
        hideSkillPicker();
        hideReferencePicker();
        return Boolean(closedSkill || closedRef);
      },
      commitSession() {
        sessionAttachedIds.clear();
        richComposerControllers.delete(controller);
        if (observer) observer.disconnect();
      },
      async cancelSession() {
        controller.clear();
        richComposerControllers.delete(controller);
        if (observer) observer.disconnect();
        const toDetach = [...sessionAttachedIds].filter(id => !richAllReferencedSources(controller).has(id));
        sessionAttachedIds.clear();
        for (const id of toDetach) {
          if (typeof chatSources !== 'undefined' && chatSources.some(source => source.id === id) && typeof removeSource === 'function') {
            await removeSource(id).catch(() => {});
          }
        }
      },
      destroy() {
        destroyed = true;
        richComposerControllers.delete(controller);
        if (observer) observer.disconnect();
        input.removeEventListener('input', onInput);
        input.removeEventListener('keydown', onKeyDown);
        input.removeEventListener('blur', onBlur);
        input.removeEventListener('paste', onPaste);
        if (referencePicker) {
          referencePicker.removeEventListener('scroll', onRefScroll);
          referencePicker.removeEventListener('wheel', onRefWheel);
        }
      },
      refreshSkills: () => updateSkillPicker(),
      hideSkillPicker: () => hideSkillPicker(),
      hideReferencePicker: () => hideReferencePicker(),
      chooseSkill: (name) => chooseSkill(name),
      chooseReference: (id, title) => chooseReference(id, title),
      updateReferencePicker: () => updateReferencePicker(),
      recognizePastedMentions: (pasted, start) => recognizePastedMentions(pasted, start),
    };

    if (!isMainComposer && typeof MutationObserver === 'function') {
      observer = new MutationObserver(records => {
        if (syncDepth > 0 || destroyed) return;
        const here = new Set(Mentions.mentionedSources(input));
        const gone = new Set();
        for (const record of records) {
          for (const node of record.removedNodes) {
            if (Mentions.isMention(node)) gone.add(node.getAttribute(Mentions.SOURCE_ATTR));
            else if (node.nodeType === 1) {
              for (const id of Mentions.mentionedSources(node)) gone.add(id);
            }
          }
        }
        const elsewhere = richAllReferencedSources(controller);
        for (const id of gone) {
          if (!here.has(id) && !elsewhere.has(id) && typeof chatSources !== 'undefined'
            && chatSources.some(source => source.id === id) && typeof removeSource === 'function') {
            sessionAttachedIds.delete(id);
            removeSource(id).catch(err => typeof setSourceMessage === 'function' && setSourceMessage(err.message));
          }
        }
      });
      observer.observe(input, { childList: true, subtree: true });
    }

    richComposerControllers.add(controller);

    function skillToken() {
      return Mentions.slashToken(richPlainValue(input), input.selectionStart);
    }

    function hideSkillPicker() {
      skillGeneration += 1;
      activeSkillToken = null;
      if (!skillPicker) return;
      skillPicker.hidden = true;
      skillPicker.innerHTML = '';
    }

    function appendPreservingPills(text, keptPills) {
      let rest = text;
      while (rest) {
        const next = keptPills
          .filter(entry => entry.pill.parentNode !== input && entry.label)
          .map(entry => ({ entry, at: rest.indexOf(entry.label) }))
          .filter(match => match.at >= 0)
          .sort((left, right) => left.at - right.at)[0];
        if (!next) break;
        if (next.at > 0) input.appendChild(doc.createTextNode(rest.slice(0, next.at)));
        input.appendChild(next.entry.pill);
        rest = rest.slice(next.at + next.entry.label.length);
      }
      if (rest) input.appendChild(doc.createTextNode(rest));
    }

    function insertPill(token, pill) {
      const text = richPlainValue(input);
      const caret = input.selectionStart;
      const end = token.end == null ? caret : token.end;
      const after = text.slice(end);
      const gap = /^\s/.test(after) ? '' : ' ';
      const afterPill = token.start + pill.textContent.length + gap.length;
      const range = adapter.rangeForOffsets(token.start, end);
      if (range) {
        withoutSync(() => {
          range.deleteContents();
          if (gap) range.insertNode(doc.createTextNode(gap));
          range.insertNode(pill);
        });
        adapter.setCaret(caret > end ? caret + (afterPill - end) : afterPill);
        input.dispatchEvent(new Event('input', { bubbles: true }));
        input.focus();
        return;
      }
      const before = text.slice(0, token.start);
      const keptPills = [...input.querySelectorAll('.' + Mentions.MENTION_CLASS + ', .' + Mentions.SKILL_CLASS)]
        .map(node => ({ pill: node, label: node.textContent }));
      withoutSync(() => {
        input.replaceChildren();
        appendPreservingPills(before, keptPills);
        input.appendChild(pill);
        if (gap) input.appendChild(doc.createTextNode(gap));
        appendPreservingPills(after, keptPills);
      });
      adapter.setCaret(caret > end ? caret + (afterPill - end) : afterPill);
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.focus();
    }

    function chooseSkill(name) {
      if (!name) return;
      const plain = richPlainValue(input);
      let token = skillToken();
      if (!token && activeSkillToken && plain.slice(activeSkillToken.start, activeSkillToken.end) === '/' + activeSkillToken.query) {
        token = activeSkillToken;
      }
      if (token) {
        hideSkillPicker();
        insertPill(token, buildSkillPillElement(doc, name));
        return;
      }
      hideSkillPicker();
      withoutSync(() => {
        input.replaceChildren(buildSkillPillElement(doc, name), doc.createTextNode(' '));
      });
      adapter.setCaret(name.length + 2);
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.focus();
    }

    function moveSkillActive(dir) {
      if (!skillPicker) return;
      const items = [...skillPicker.querySelectorAll('.sk')];
      if (!items.length) return;
      let i = items.findIndex(x => x.classList.contains('active'));
      items.forEach(x => x.classList.remove('active'));
      i = (i < 0 ? (dir > 0 ? 0 : items.length - 1) : (i + dir + items.length) % items.length);
      items[i].classList.add('active');
      if (typeof items[i].scrollIntoView === 'function') items[i].scrollIntoView({ block: 'nearest' });
    }

    function updateSkillPicker() {
      if (!skillPicker) return;
      skillGeneration += 1;
      const token = skillToken();
      const installedSkills = typeof skills !== 'undefined' && Array.isArray(skills) ? skills : [];
      if (!token || !installedSkills.length) { hideSkillPicker(); return; }
      const matches = typeof Mentions.offerSkillRows === 'function'
        ? Mentions.offerSkillRows(token.query, installedSkills)
        : installedSkills.filter(s => s.name.toLowerCase().startsWith(token.query.toLowerCase()));
      if (!matches.length) { hideSkillPicker(); return; }
      activeSkillToken = token;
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
      if (!referencePicker) return;
      referencePicker.hidden = true;
      referencePicker.replaceChildren();
      resetReferencePages();
      input.removeAttribute('aria-activedescendant');
    }

    function referenceToken() {
      return Mentions.mentionToken(richPlainValue(input), input.selectionStart);
    }

    function referenceTitle(entry) {
      return entry.title || t('docactions.untitled');
    }

    function referenceMatches() {
      const token = referenceToken();
      if (!token) return [];
      const query = token.query.toLowerCase();
      const owner = typeof activeConversationBinding === 'function' ? activeConversationBinding() : { kind: 'empty', id: null };
      const openId = owner.kind === 'document' ? owner.id : null;
      return referenceRows
        .filter(entry => !entry.archived && entry.id !== openId)
        .map(entry => ({ doc: entry, at: referenceTitle(entry).toLowerCase().indexOf(query) }))
        .filter(item => !query || item.at >= 0)
        .sort((left, right) => (left.at === 0 ? 0 : 1) - (right.at === 0 ? 0 : 1));
    }

    function referenceOfferRows() {
      const token = referenceToken();
      if (!token) return [];
      if (isLibraryWorkspaceOwner()) {
        return Mentions.offerRows(
          token.query,
          [],
          referenceMatches().map(entry => entry.doc),
          referenceFolders,
          { complete: !referenceHasMore, titleOf: referenceTitle, includeChoose: false },
        );
      }
      const sourcesList = typeof chatSources !== 'undefined' ? chatSources : [];
      return Mentions.offerRows(
        token.query,
        sourcesList,
        referenceMatches().map(entry => entry.doc),
        referenceFolders,
        { complete: !referenceHasMore, titleOf: referenceTitle },
      );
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
      if (!referencePicker) return;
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
            id: optionPrefix + '-ref-option-' + index,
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
      if (!referencePicker) return;
      const items = [...referencePicker.querySelectorAll('.sk')];
      const item = items[index];
      if (!item) return;
      items.forEach(row => { row.classList.remove('active'); row.setAttribute('aria-selected', 'false'); });
      item.classList.add('active');
      item.setAttribute('aria-selected', 'true');
      if (typeof item.scrollIntoView === 'function') item.scrollIntoView({ block: 'nearest' });
      input.setAttribute('aria-activedescendant', item.id);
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
      if (!referencePicker || !referenceToken() || !allowReferences()) { hideReferencePicker(); return; }
      const requested = referenceToken().query;
      if (referenceQuery === requested && referenceRows.length) return;
      await loadReferencePage(requested, epoch);
      if (epoch !== referenceEpoch || destroyed) return;
      const token = referenceToken();
      if (!token) { hideReferencePicker(); return; }
      if (token.query !== requested) return;
      const rows = referenceOfferRows();
      if (!rows.length) { hideReferencePicker(); return; }
      paintReferenceOptions(rows, false);
      referencePicker.hidden = false;
      input.setAttribute('aria-activedescendant', optionPrefix + '-ref-option-' + Mentions.initialHighlight(rows));
    }

    async function updateReferencePicker() {
      const epoch = ++referenceEpoch;
      try {
        await renderReferencePicker(epoch);
      } catch (err) {
        console.error('[papyrus] reference picker failed', err);
        if (epoch === referenceEpoch) hideReferencePicker();
      }
    }

    function insertMention(token, sourceId, title) {
      if (!sourceId) return;
      insertPill(token, buildMentionPillElement(doc, sourceId, title));
    }

    function trackNewlyAttached(beforeIds, newSources) {
      if (!trackSessionSources || !newSources) return;
      for (const source of newSources) {
        if (source?.id && !beforeIds.has(source.id)) sessionAttachedIds.add(source.id);
      }
    }

    async function moveReferenceActive(dir) {
      if (referenceMoving || !referencePicker) return;
      referenceMoving = true;
      try {
        const items = [...referencePicker.querySelectorAll('.sk')];
        if (!items.length) return;
        let index = items.findIndex(item => item.classList.contains('active'));
        if (index < 0) index = 0;
        const next = index + dir;
        if (next >= items.length) {
          if (dir > 0 && referenceHasMore) {
            const epoch = referenceEpoch;
            const requested = referenceQuery;
            const before = items.length;
            await loadReferencePage(requested, epoch);
            if (epoch !== referenceEpoch || destroyed) return;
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

    const onRefScroll = () => {
      if (!referencePicker || referencePicker.hidden || !referenceHasMore || referenceLoad) return;
      const remaining = referencePicker.scrollHeight - referencePicker.scrollTop - referencePicker.clientHeight;
      if (remaining > 24) return;
      const epoch = referenceEpoch;
      const requested = referenceQuery;
      loadReferencePage(requested, epoch).then(() => {
        if (epoch !== referenceEpoch || destroyed) return;
        paintReferenceOptions(referenceOfferRows(), true);
      });
    };

    const onRefWheel = event => {
      if (!referencePicker || referencePicker.hidden || event.deltaY <= 0 || !referenceHasMore) return;
      const atEnd = referencePicker.scrollTop + referencePicker.clientHeight >= referencePicker.scrollHeight - 4;
      if (!atEnd) return;
      event.preventDefault();
      const epoch = referenceEpoch;
      const requested = referenceQuery;
      loadReferencePage(requested, epoch).then(() => {
        if (epoch !== referenceEpoch || destroyed) return;
        paintReferenceOptions(referenceOfferRows(), true);
      });
    };

    if (referencePicker) {
      referencePicker.addEventListener('scroll', onRefScroll);
      referencePicker.addEventListener('wheel', onRefWheel, { passive: false });
    }

    function chooseOfferRow(option) {
      if (option.dataset.choose) return chooseNewSources();
      const title = option.querySelector('b').textContent;
      if (option.dataset.source) return chooseAttachedSource(option.dataset.source, title);
      if (option.dataset.libraryFolder) return chooseLibraryFolder(option.dataset.libraryFolder, title);
      return chooseReference(option.dataset.document, title);
    }

    function chooseAttachedSource(sourceId, name) {
      const chosenFor = referenceToken();
      hideReferencePicker();
      const at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
      if (at && typeof chatSources !== 'undefined' && chatSources.some(source => source.id === sourceId)) {
        insertMention(at, sourceId, name);
      }
      input.focus();
    }

    async function chooseLibraryFolder(folderId, name) {
      const chosenFor = referenceToken();
      hideReferencePicker();
      if (!allowReferences()) return;
      if (isLibraryWorkspaceOwner()) {
        const at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
        if (at && folderId) insertMention(at, 'folder://library/' + folderId, name);
        input.focus();
        return;
      }
      const owner = activeConversationBinding();
      const beforeIds = new Set((typeof chatSources !== 'undefined' ? chatSources : []).map(s => s.id));
      try {
        const state = await api(owner.apiBase + '/sources/library-folders', {
          method: 'POST',
          body: JSON.stringify({ folder: folderId }),
        });
        if (!owner.ownsView() || !allowReferences()) return;
        chatSources = state.sources || [];
        renderSources();
        const attached = chatSources.find(source => source.kind === 'library_folder'
          && source.path === 'folder://library/' + folderId);
        if (attached) trackNewlyAttached(beforeIds, [attached]);
        const at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
        if (at && attached) {
          insertMention(at, attached.id, attached.name);
          setSourceMessage(t('sources.referenceAttached', { title: attached.name }));
        } else {
          setSourceMessage(t('sources.referenceAttachedUnnamed', { title: name }));
        }
      } catch (err) {
        if (owner.ownsView() && allowReferences()) setSourceMessage(err.message);
      }
      input.focus();
    }

    async function chooseNewSources() {
      const chosenFor = referenceToken();
      hideReferencePicker();
      if (!allowReferences()) return;
      const owner = sourceRequestOwner();
      const beforeIds = new Set((typeof chatSources !== 'undefined' ? chatSources : []).map(s => s.id));
      try {
        const result = await approveChosenSources(owner);
        if (!result || !result.allowed || !sourceRequestIsCurrent(owner)) return;
        const attached = result.items
          .map(item => chatSources.find(source => source.path === item.path
            && (item.kind === 'file' ? source.kind === 'disk_file' : source.kind === 'folder' || !source.kind)))
          .filter(Boolean);
        trackNewlyAttached(beforeIds, attached);
        let at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
        if (!at) {
          setSourceMessage(t('sources.sourcesAttachedUnnamed'));
          return;
        }
        for (const source of attached) {
          insertMention(at, source.id, source.name);
          const caret = input.selectionStart;
          at = { start: caret, end: caret };
        }
        setSourceMessage(result.copy.allowed);
      } catch (err) {
        if (!sourceRequestIsCurrent(owner) || isChooserCancellation(err)) return;
        setSourceMessage(err.message, 'error');
      } finally {
        input.focus();
      }
    }

    async function chooseReference(documentId, title) {
      const chosenFor = referenceToken();
      hideReferencePicker();
      if (!allowReferences()) return;
      if (isLibraryWorkspaceOwner()) {
        const at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
        if (at && documentId) insertMention(at, 'document://library/' + documentId, title);
        input.focus();
        return;
      }
      const owner = activeConversationBinding();
      const beforeIds = new Set((typeof chatSources !== 'undefined' ? chatSources : []).map(s => s.id));
      try {
        const state = await api(owner.apiBase + '/sources/references', {
          method: 'POST',
          body: JSON.stringify({ document: documentId }),
        });
        if (!owner.ownsView() || !allowReferences()) return;
        chatSources = state.sources || [];
        renderSources();
        const attached = chatSources.find(source => source.path === 'document://library/' + documentId);
        if (attached) trackNewlyAttached(beforeIds, [attached]);
        const at = Mentions.locateMentionToken(richPlainValue(input), chosenFor);
        if (at) {
          insertMention(at, attached && attached.id, title);
          setSourceMessage(t('sources.referenceAttached', { title }));
        } else {
          setSourceMessage(t('sources.referenceAttachedUnnamed', { title }));
        }
      } catch (err) {
        if (owner.ownsView() && allowReferences()) setSourceMessage(err.message);
      }
      input.focus();
    }

    async function attachResolvedMention(documentId, title, token, expected) {
      if (!allowReferences()) return;
      if (isLibraryWorkspaceOwner()) {
        if (richPlainValue(input).slice(token.start, token.end) !== expected) return;
        if (documentId) insertMention(token, 'document://library/' + documentId, title);
        return;
      }
      const owner = activeConversationBinding();
      const beforeIds = new Set((typeof chatSources !== 'undefined' ? chatSources : []).map(s => s.id));
      try {
        const state = await api(owner.apiBase + '/sources/references', {
          method: 'POST',
          body: JSON.stringify({ document: documentId }),
        });
        if (!owner.ownsView() || !allowReferences()) return;
        if (richPlainValue(input).slice(token.start, token.end) !== expected) return;
        chatSources = state.sources || [];
        renderSources();
        const attached = chatSources.find(source => source.path === 'document://library/' + documentId);
        if (attached) trackNewlyAttached(beforeIds, [attached]);
        insertMention(token, attached && attached.id, title);
        setSourceMessage(t('sources.referenceAttached', { title }));
      } catch (err) {
        if (owner.ownsView() && allowReferences()) setSourceMessage(err.message);
      }
    }

    async function recognizePastedMentions(pasted, jsStart) {
      if (!pasted || !pasted.includes('@') || !allowReferences()) return;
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
        if (richPlainValue(input).slice(start, end) !== expected) continue;
        await attachResolvedMention(mention.document_id, mention.title, { start, end }, expected);
      }
    }

    const onInput = () => {
      updateSkillPicker();
      void updateReferencePicker();
      if (typeof opts?.onInput === 'function') opts.onInput(controller.getPayload());
    };

    const onBlur = () => {
      const sg = skillGeneration;
      const rg = referenceEpoch;
      setTimeout(() => {
        if (sg === skillGeneration) hideSkillPicker();
        if (rg === referenceEpoch) hideReferencePicker();
      }, 120);
    };

    const onKeyDown = ev => {
      const refOpen = referencePicker && !referencePicker.hidden;
      const skOpen = skillPicker && !skillPicker.hidden;
      if (ev.key === 'Escape') {
        if (refOpen || skOpen) {
          ev.preventDefault();
          ev.stopPropagation();
          hideSkillPicker();
          hideReferencePicker();
          return;
        }
        if (typeof opts?.onCancel === 'function') {
          ev.preventDefault();
          ev.stopPropagation();
          opts.onCancel();
        }
        return;
      }
      if (refOpen) {
        if (ev.key === 'ArrowDown') { ev.preventDefault(); void moveReferenceActive(1); return; }
        if (ev.key === 'ArrowUp') { ev.preventDefault(); void moveReferenceActive(-1); return; }
        if (ev.key === 'Enter' || ev.key === 'Tab') {
          const item = referencePicker.querySelector('.sk.active');
          if (item) { ev.preventDefault(); chooseOfferRow(item); return; }
          if (ev.key === 'Tab') { hideReferencePicker(); return; }
        }
      }
      if (skOpen) {
        if (ev.key === 'ArrowDown') { ev.preventDefault(); moveSkillActive(1); return; }
        if (ev.key === 'ArrowUp') { ev.preventDefault(); moveSkillActive(-1); return; }
        if (ev.key === 'Enter' || ev.key === 'Tab') {
          const item = skillPicker.querySelector('.sk.active');
          if (item) { ev.preventDefault(); chooseSkill(item.dataset.name); return; }
        }
      }
      if ((ev.metaKey || ev.ctrlKey) && ev.key === 'Enter') {
        if (typeof opts?.onSubmit === 'function') {
          ev.preventDefault();
          opts.onSubmit(controller.getPayload());
        }
        return;
      }
      if (submitOnEnter && ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) {
        if (typeof opts?.onSubmit === 'function') {
          ev.preventDefault();
          opts.onSubmit(controller.getPayload());
        }
      }
    };

    const onPaste = ev => {
      if (isMainComposer) return; // authoring.js already owns rich/image paste handling on #chatinput
      const text = ev.clipboardData?.getData('text/plain');
      if (!text) return;
      const start = input.selectionStart;
      setTimeout(() => { void recognizePastedMentions(text, start); }, 0);
    };

    input.addEventListener('input', onInput);
    input.addEventListener('keydown', onKeyDown);
    input.addEventListener('blur', onBlur);
    input.addEventListener('paste', onPaste);

    return controller;
  }

  function createFloatingCommentOverlay(options) {
    const doc = options?.document || document;
    const rich = Boolean(options?.rich);
    let currentRect = options?.rect || { left: 16, top: 16, right: 200, bottom: 48, width: 184, height: 32 };
    let closed = false;
    let controller = null;
    let sending = false;

    const compose = Signal.commentCompose({
      document: doc,
      rich,
      actionVariant: options?.actionVariant,
      fieldVariant: options?.fieldVariant,
      rows: options?.rows,
      autoGrow: options?.autoGrow,
      label: options?.label,
      placeholder: options?.placeholder,
      value: options?.value || '',
      disabled: Boolean(options?.disabled),
      cancelLabel: options?.cancelLabel,
      ...(options?.sendActions
        ? { sendActions: options.sendActions }
        : {
            sendLabel: options?.sendLabel,
            onSend: () => { void submit(null); },
          }),
      skillPickerLabel: options?.skillPickerLabel,
      referencePickerLabel: options?.referencePickerLabel,
      onCancel: () => { void cancel(); },
      onDraftChange: text => {
        if (typeof options?.onDraftChange === 'function') options.onDraftChange(text);
        syncActions();
      },
    });

    const panel = Signal.floatingPanel({
      document: doc,
      presentation: 'compose',
      role: 'dialog',
      className: ['comment-overlay', ...(Array.isArray(options?.className) ? options.className : options?.className ? [options.className] : [])],
      attributes: {
        'aria-label': options?.ariaLabel || '',
        'data-papyrus-comment-ui': 'box',
      },
      content: [compose, ...(options?.extraContent || [])],
    });
    doc.body.appendChild(panel);

    const inputEl = compose.querySelector(rich ? '.comment-compose__input' : 'textarea');
    const actionButtons = [...compose.querySelectorAll('[data-act]')];
    const sendButtons = actionButtons.filter(btn => btn.getAttribute('data-act') !== 'cancel');

    function currentPayload() {
      if (controller) return controller.getPayload();
      const text = inputEl ? String(inputEl.value || '') : '';
      return { message: text, skill: null, skills: [], mentions: [] };
    }

    function syncActions() {
      const payload = currentPayload();
      const hasText = Boolean(payload.message && payload.message.trim());
      const disabled = Boolean(options?.isDisabled?.()) || sending || !hasText;
      for (const btn of sendButtons) {
        if (Signal.button && typeof Signal.button.configure === 'function') {
          Signal.button.configure(btn, { disabled });
        } else {
          btn.disabled = disabled;
        }
      }
      updatePosition();
    }

    function updatePosition(nextRect) {
      if (closed) return;
      if (nextRect) currentRect = nextRect;
      const anchor = typeof options?.getAnchorRect === 'function' ? options.getAnchorRect(currentRect) : currentRect;
      const vw = typeof window !== 'undefined' ? window.innerWidth : 1280;
      const vh = typeof window !== 'undefined' ? window.innerHeight : 800;
      const pw = panel.offsetWidth || 360;
      const ph = panel.offsetHeight || 160;
      const gap = 8;
      panel.style.position = 'fixed';
      panel.style.left = Math.max(gap, Math.min(vw - pw - gap, (anchor.right ?? anchor.left ?? gap) - pw)) + 'px';
      panel.style.top = Math.max(gap, Math.min(vh - ph - gap, anchor.top ?? gap)) + 'px';
    }

    const resizeObserver = typeof ResizeObserver === 'function' ? new ResizeObserver(() => updatePosition()) : null;
    if (resizeObserver) resizeObserver.observe(panel);
    const onViewport = () => updatePosition();
    if (typeof window !== 'undefined') {
      window.addEventListener('scroll', onViewport, true);
      window.addEventListener('resize', onViewport);
    }

    async function close({ detach = false, focusTarget = null } = {}) {
      if (closed) return;
      closed = true;
      if (resizeObserver) resizeObserver.disconnect();
      if (typeof window !== 'undefined') {
        window.removeEventListener('scroll', onViewport, true);
        window.removeEventListener('resize', onViewport);
      }
      if (controller) {
        if (detach) await controller.cancelSession();
        else controller.commitSession();
        controller.destroy();
      }
      panel.remove();
      if (focusTarget && typeof focusTarget.focus === 'function') {
        try { focusTarget.focus({ preventScroll: true }); } catch (_) { focusTarget.focus(); }
      }
    }

    async function cancel() {
      if (closed) return;
      await close({ detach: true });
      if (typeof options?.onCancel === 'function') options.onCancel();
    }

    async function submit(actionId) {
      if (closed || sending || options?.isDisabled?.()) return;
      const payload = currentPayload();
      if (!payload.message || !payload.message.trim()) return;
      if (typeof options?.onSubmit === 'function') {
        sending = true;
        syncActions();
        try {
          const keepOpen = await options.onSubmit(payload, actionId);
          if (keepOpen === false) return;
        } finally {
          sending = false;
          if (!closed) syncActions();
        }
      }
      await close({ detach: false });
    }

    if (rich && inputEl) {
      const skillPicker = compose.querySelector('[data-comment-skill-picker]');
      const referencePicker = compose.querySelector('[data-comment-reference-picker]');
      controller = createRichComposerController({
        input: inputEl,
        skillPicker,
        referencePicker,
        submitOnEnter: false,
        trackSessionSources: true,
        allowReferences: options?.allowReferences,
        onInput: payload => {
          if (typeof options?.onDraftChange === 'function') options.onDraftChange(payload.message);
          syncActions();
        },
        onCancel: () => { void cancel(); },
        onSubmit: () => {
          const preferred = sendButtons.length ? (sendButtons[0].getAttribute('data-destination') || null) : null;
          void submit(preferred);
        },
      });
    } else if (inputEl) {
      inputEl.addEventListener('keydown', ev => {
        if (ev.key === 'Escape') {
          ev.preventDefault();
          ev.stopPropagation();
          void cancel();
          return;
        }
        if ((ev.metaKey || ev.ctrlKey) && ev.key === 'Enter') {
          ev.preventDefault();
          void submit(null);
        }
      });
    }

    if (options?.sendActions) {
      sendButtons.forEach(btn => {
        const dest = btn.getAttribute('data-destination') || btn.dataset?.destination || null;
        btn.addEventListener('click', ev => {
          ev.preventDefault();
          ev.stopImmediatePropagation();
          void submit(dest);
        }, true);
      });
    }

    updatePosition();
    syncActions();
    if (inputEl && typeof inputEl.focus === 'function') {
      try { inputEl.focus({ preventScroll: true }); } catch (_) { inputEl.focus(); }
    }

    return {
      panel,
      compose,
      input: inputEl,
      controller,
      updatePosition,
      syncActions,
      setValue(text) {
        if (controller) {
          controller.withoutSync(() => {
            inputEl.replaceChildren();
            if (text) inputEl.appendChild(doc.createTextNode(text));
          });
        } else if (inputEl) {
          inputEl.value = String(text || '');
        }
        syncActions();
      },
      focus() {
        if (inputEl && typeof inputEl.focus === 'function') inputEl.focus();
      },
      close,
      cancel,
      isClosed: () => closed,
    };
  }

