// REQ-PAP-361 / DET-PAP-354: transient, anchor-scoped document editing.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusInlineEditor = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  // Issue #1320: editability follows the text, not a tag list. PROTECTED is
  // the one list of content whose text stays out of reach; inside a passage it
  // is an island that keeps its stored bytes.
  const PROTECTED = 'script,style,template,noscript,title,xmp,noembed,noframes,plaintext,svg,math,canvas,iframe,object,embed,audio,video,button,textarea,select,form,input:not([type=checkbox])';
  const CHROME = '[data-papyrus-inline-editor],[data-helper-occupancy],[data-papyrus-find-overlay]';
  const FORBIDDEN = PROTECTED + ',' + CHROME;
  // Every other element, unknown and custom ones included, is phrasing.
  const BLOCK = /^(ADDRESS|ARTICLE|ASIDE|BLOCKQUOTE|BODY|CAPTION|CENTER|COL|COLGROUP|DD|DETAILS|DIALOG|DIR|DIV|DL|DT|FIELDSET|FIGCAPTION|FIGURE|FOOTER|FORM|H[1-6]|HEADER|HGROUP|HR|HTML|LEGEND|LI|MAIN|MENU|NAV|OL|P|PRE|SEARCH|SECTION|SUMMARY|TABLE|TBODY|TD|TFOOT|TH|THEAD|TR|UL)$/;
  const NOT_PASSAGE = /^(HTML|BODY|TABLE|THEAD|TBODY|TFOOT|TR|COLGROUP|COL)$/;
  const ISLAND = 'data-papyrus-inline-island';
  const REVEAL_LABEL = '[data-papyrus-inline-editor="revealed-label"]';
  // Issue #1069: hidden authored text is revealed while editing. The reveal
  // attribute is editor-owned: clean clones restore its authored absence.
  const REVEALED = 'data-papyrus-inline-revealed';
  const REVEAL_KINDS = { LI: 'list-item', TABLE: 'table', THEAD: 'table-row-group', TBODY: 'table-row-group', TFOOT: 'table-row-group', TR: 'table-row', TD: 'table-cell', TH: 'table-cell' };
  // Issue #1084: authored style attributes of revealed elements, restored
  // exactly on conceal and in clean clones.
  const revealedStyles = new WeakMap();
  const INLINE = /^(A|ABBR|B|BDI|BDO|CITE|CODE|DATA|DFN|EM|I|KBD|MARK|Q|S|SAMP|SMALL|SPAN|STRONG|SUB|SUP|TIME|U|VAR)$/;
  const MANAGED = ['contenteditable', 'spellcheck', 'data-papyrus-inline-active', 'data-pid'];
  const CLONE_MANAGED = MANAGED.concat(REVEALED, ISLAND, 'data-papyrus-find-opened');
  const instances = new WeakMap();
  const DEFAULTS = {
    toolbar: 'Editing tools', bold: 'Bold', strike: 'Strikethrough', addParagraph: 'Add paragraph',
    deleteParagraph: 'Delete paragraph', addBullet: 'Add list item', deleteBullet: 'Delete list item',
    addRow: 'Add table row', deleteRow: 'Delete table row', addCheck: 'Add checklist item',
    deleteCheck: 'Delete checklist item', undo: 'Undo', redo: 'Redo', save: 'Save changes',
    cancel: 'Discard changes', retry: 'Retry saving', saving: 'Saving changes…', saved: 'Changes saved',
    unsaved: 'Unsaved changes', error: 'Changes could not be saved. Your draft is retained.',
    newParagraph: 'New paragraph', newBullet: 'New list item', newCheck: 'New checklist item',
    newItem: 'New item', emptyCell: '—', selectText: 'Select text to format', hiddenText: 'Hidden in the document',
    openLink: 'Open link', expandSection: 'Expand section', collapseSection: 'Collapse section',
  };

  function elements(node) { return [node, ...Array.from(node.querySelectorAll('*'))]; }
  function snapshotAttributes(node) {
    const result = new WeakMap();
    elements(node).forEach(element => result.set(element, Object.fromEntries(CLONE_MANAGED.map(name => [name, element.getAttribute(name)]))));
    return result;
  }
  function restoreAttributes(element, original, includeIdentifiers = true, names = MANAGED) {
    names.filter(name => includeIdentifiers || name !== 'data-pid').forEach(name => {
      const value = original ? original[name] : null;
      if (value == null) element.removeAttribute(name);
      else element.setAttribute(name, value);
    });
  }
  // Modes (issue #1320): 'authored' is the document as written; 'state' keeps
  // island marks for local undo steps; 'wire' sends each island as a
  // placeholder the server replaces with the island's stored bytes.
  function cleanClone(node, originals, mode = 'authored') {
    const clone = node.cloneNode(true);
    function clean(source, target) {
      if (source.nodeType !== 1) return;
      const island = source.getAttribute(ISLAND);
      if (island != null && mode === 'wire') {
        const keep = target.ownerDocument.createElement('papyrus-keep');
        keep.setAttribute('data-index', island); keep.setAttribute('data-tag', source.tagName.toLowerCase());
        target.replaceWith(keep);
        return;
      }
      if (source.getAttribute(REVEALED) === 'details' || source.hasAttribute('data-papyrus-find-opened')) target.removeAttribute('open');
      if (revealedStyles.has(source)) {
        const style = revealedStyles.get(source);
        if (style === null) target.removeAttribute('style'); else target.setAttribute('style', style);
      }
      restoreAttributes(target, originals && originals.get(source), true, CLONE_MANAGED);
      if (island != null && mode === 'state') { target.setAttribute('contenteditable', 'false'); target.setAttribute(ISLAND, island); }
      const sources = Array.from(source.childNodes), targets = Array.from(target.childNodes);
      sources.forEach((child, index) => {
        const copy = targets[index];
        if (child.nodeType === 1 && child.matches('[data-papyrus-inline-editor],[data-helper-occupancy],[data-papyrus-find-overlay]')) copy.remove();
        else clean(child, copy);
      });
    }
    clean(node, clone);
    return clone;
  }
  function hasUniqueAnchor(element) {
    const anchor = element && element.getAttribute('data-papyrus-anchor');
    if (!/^[0-9a-f]{16}$/.test(anchor || '')) return false;
    const matches = element.ownerDocument.querySelectorAll('[data-papyrus-anchor="' + anchor + '"]');
    return matches.length === 1;
  }
  const tagOf = element => String(element.tagName).toUpperCase();
  const phrasing = element => !BLOCK.test(tagOf(element));
  function excluded(node) {
    const element = node.nodeType === 1 ? node : node.parentElement;
    return !element || !!element.closest(FORBIDDEN);
  }
  // DET-PAP-354 (#1320): the nearest non-phrasing ancestor-or-self.
  function blockOf(element) {
    let current = element;
    while (current && current.nodeType === 1 && phrasing(current)) current = current.parentElement;
    return current && current.nodeType === 1 ? current : null;
  }
  function ownsText(element) {
    const walker = element.ownerDocument.createTreeWalker(element, 4);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (/\S/.test(node.data) && !excluded(node) && blockOf(node.parentElement) === element) return true;
    }
    return false;
  }
  function holdsBlocks(element) {
    return Array.from(element.querySelectorAll('*')).some(node => !phrasing(node) && !node.closest(FORBIDDEN));
  }
  function isInheritedLocked(element, inheritedLocks) {
    if (!inheritedLocks || !inheritedLocks.size) return false;
    for (let node = element; node && node.nodeType === 1; node = node.parentElement) {
      if (node.hasAttribute('data-papyrus-open') && !node.hasAttribute('data-papyrus-locked')) return false;
      const anchor = node.getAttribute('data-papyrus-anchor');
      if (anchor && inheritedLocks.has(anchor)) return true;
    }
    return false;
  }
  function containsInheritedLock(element, inheritedLocks) {
    if (!inheritedLocks || !inheritedLocks.size) return false;
    return elements(element).some(node => {
      const anchor = node.getAttribute('data-papyrus-anchor');
      return anchor && inheritedLocks.has(anchor);
    });
  }
  function isEligible(element, originals, inheritedLocks = null) {
    if (!element || element.nodeType !== 1 || !hasUniqueAnchor(element)) return false;
    if (inheritedLocks && inheritedLocks.size && (isInheritedLocked(element, inheritedLocks) || containsInheritedLock(element, inheritedLocks))) return false;
    const tag = tagOf(element);
    if (phrasing(element) || NOT_PASSAGE.test(tag) || element.closest(FORBIDDEN)) return false;
    const parent = element.parentElement && tagOf(element.parentElement);
    if ((tag === 'LI' && !['UL', 'OL', 'MENU'].includes(parent))
        || (['TD', 'TH'].includes(tag) && parent !== 'TR')
        || (tag === 'FIGCAPTION' && parent !== 'FIGURE')
        || (/^(P|H[1-6])$/.test(tag) && ['TABLE', 'THEAD', 'TBODY', 'TFOOT', 'TR', 'UL', 'OL', 'P'].includes(parent))) return false;
    if (element.querySelector('[contenteditable]:not([' + ISLAND + '])')) return false;
    const editableOwner = element.closest('[contenteditable]');
    if (editableOwner) {
      const baseline = originals && originals.get(editableOwner);
      if (!baseline || baseline.contenteditable != null) return false;
    }
    // A container that only holds blocks is not a passage: its blocks are.
    return ownsText(element) || !holdsBlocks(element);
  }
  // Issue #1320: every authored text no editable passage owns. Protected
  // content and editor chrome are not authored text.
  function coverage(doc, originals) {
    const gaps = [];
    const walker = doc.createTreeWalker(doc.body, 4);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!/\S/.test(node.data) || excluded(node)) continue;
      const owner = blockOf(node.parentElement);
      const reason = !owner || /^(BODY|HTML)$/.test(tagOf(owner)) ? 'body'
        : !hasUniqueAnchor(owner) ? 'unanchored'
        : isEligible(owner, originals) ? null : 'ineligible';
      if (reason) gaps.push({ text: node.data.trim(), reason });
    }
    return gaps;
  }
  // Outermost protected descendants, in document order.
  function islandsOf(passage) {
    return Array.from(passage.querySelectorAll(PROTECTED)).filter(node => {
      const outer = node.parentElement && node.parentElement.closest(PROTECTED);
      return !node.closest(CHROME) && (!outer || !passage.contains(outer));
    });
  }
  function removeNewIdentity(node) {
    elements(node).forEach(element => {
      ['data-papyrus-anchor', 'data-pid', 'id', 'contenteditable', 'spellcheck', 'data-papyrus-inline-active'].forEach(name => element.removeAttribute(name));
    });
    return node;
  }
  function structuralEdit(active, command, labels = DEFAULTS, originals, inheritedLocks = null) {
    if (!active || !hasUniqueAnchor(active)) return null;
    const doc = active.ownerDocument;
    const li = active.closest('li');
    const checklist = li && !!li.querySelector('input[type="checkbox"]');
    const row = active.closest('tr');
    const bodyRow = row && row.parentElement && row.parentElement.tagName === 'TBODY';
    let target = active, node = null, operation = 'after';
    if (command === 'add-p' && /^(P|H[1-6])$/.test(active.tagName)) {
      node = doc.createElement('p'); node.textContent = labels.newParagraph;
    } else if (command === 'del-p' && active.tagName === 'P') operation = 'delete';
    else if ((command === 'add-bullet' || command === 'del-bullet') && li && !checklist && /^(UL|OL)$/.test(li.parentElement.tagName)) {
      target = li;
      if (command === 'del-bullet') operation = 'delete';
      else { node = li.cloneNode(false); node.textContent = labels.newBullet; }
    } else if ((command === 'add-check' || command === 'del-check') && li && checklist && /^(UL|OL)$/.test(li.parentElement.tagName)) {
      target = li;
      if (command === 'del-check') operation = 'delete';
      else {
        node = li.cloneNode(false);
        const oldLabel = li.querySelector('label'), label = oldLabel ? oldLabel.cloneNode(false) : doc.createElement('label');
        const checkbox = li.querySelector('input[type="checkbox"]').cloneNode(false);
        checkbox.checked = false; checkbox.removeAttribute('checked');
        label.append(checkbox, doc.createTextNode(' ' + labels.newCheck)); node.append(label);
      }
    } else if ((command === 'add-row' || command === 'del-row') && bodyRow) {
      target = row;
      if (command === 'del-row') operation = 'delete';
      else {
        node = row.cloneNode(false);
        Array.from(row.children).filter(cell => /^(TD|TH)$/.test(cell.tagName)).forEach((cell, index) => {
          const next = cell.cloneNode(false); next.textContent = index === 0 ? labels.newItem : labels.emptyCell; node.append(next);
        });
        if (!node.children.length) return null;
      }
    } else return null;
    if (!hasUniqueAnchor(target)) return null;
    if (inheritedLocks && inheritedLocks.size && (isInheritedLocked(target, inheritedLocks) || (target.parentElement && isInheritedLocked(target.parentElement, inheritedLocks)))) return null;
    const result = { anchor_id: target.getAttribute('data-papyrus-anchor'), operation };
    if (node) result.html = removeNewIdentity(cleanClone(node, originals)).outerHTML;
    return result;
  }

  function install(options = {}) {
    const doc = options.document || root.document;
    const win = options.window || doc.defaultView || root;
    const Signal = options.Signal || root.PapyrusSignal;
    if (!doc || !doc.body || !Signal) throw new TypeError('Inline editing requires a document and PapyrusSignal');
    const previous = instances.get(doc);
    if (options.mutable === false || options.review || options.streaming) {
      if (previous) previous.destroy();
      return null;
    }
    if (previous && previous.binding.documentId === options.documentId && previous.binding.renderId === options.renderId) {
      if (typeof options.enabled === 'boolean') previous.setEnabled(options.enabled);
      return previous;
    }
    if (previous) previous.destroy();
    const binding = { documentId: String(options.documentId || ''), renderId: String(options.renderId || '') };
    if (!binding.documentId || !binding.renderId) throw new TypeError('Inline editor document/render binding is required');
    const labels = { ...DEFAULTS, ...(options.labels || {}) };
    const inheritedLocks = new Set(Array.isArray(options.inheritedLocks) ? options.inheritedLocks : []);
    const historyUsesMeta = /Mac|iPhone|iPad|iPod/.test(win.navigator && win.navigator.platform || '');
    const originals = snapshotAttributes(doc.body), listeners = [], controls = {};
    let destroyed = false, enabled = options.enabled !== false, active = null, baseline = '', baselineInner = '', error = '', seq = 0;
    let pending = null, committing = null, savedSelection = null, announcedDirty = false, failedEdit = null;
    let history = { undo: false, redo: false };
    // Issue #1193 / DET-PAP-354: transient steps of the active passage, tried
    // before the workspace history and never persisted.
    let local = { undo: [], redo: [] }, boundary = true, lastGroup = null, lastInsertSpace = false;
    const send = payload => {
      if (!destroyed) (options.send || (value => win.parent.postMessage(value, '*')))({ ...binding, ...payload });
    };
    const serialize = () => active ? cleanClone(active, originals, 'wire').outerHTML : '';
    const dirty = () => !!pending || !!failedEdit || !!(active && serialize() !== baseline);
    function caretOffset() {
      const selection = win.getSelection();
      if (!active || !selection || !selection.rangeCount || !active.contains(selection.focusNode)) return null;
      const range = doc.createRange();
      range.setStart(active, 0); range.setEnd(selection.focusNode, selection.focusOffset);
      return range.toString().length;
    }
    function placeCaret(offset) {
      if (offset == null) return;
      const walker = doc.createTreeWalker(active, 4);
      let node = walker.nextNode(), last = null, remaining = offset;
      while (node && remaining > node.data.length) { remaining -= node.data.length; last = node; node = walker.nextNode(); }
      const range = doc.createRange();
      if (node) range.setStart(node, remaining);
      else if (last) range.setStart(last, last.data.length);
      else range.setStart(active, 0);
      range.collapse(true);
      const selection = win.getSelection(); selection.removeAllRanges(); selection.addRange(range);
    }
    const passageState = () => ({ inner: cleanClone(active, originals, 'state').innerHTML, caret: caretOffset() });
    function resetLocal() { local = { undo: [], redo: [] }; boundary = true; lastGroup = null; lastInsertSpace = false; }
    // A step that stands alone: bold, strikethrough, paste or another input.
    function standaloneStep() {
      local.undo.push(passageState()); local.redo = []; boundary = true; lastGroup = null;
    }
    function inputStep(event) {
      const type = String(event.inputType || '');
      const group = type.startsWith('insert') ? 'insert' : type.startsWith('delete') ? 'delete' : null;
      if (!group) { standaloneStep(); return; }
      const text = typeof event.data === 'string' ? event.data : '';
      if (boundary || group !== lastGroup || (group === 'insert' && lastInsertSpace && !/^\s/.test(text))) {
        local.undo.push(passageState()); local.redo = [];
      }
      boundary = false; lastGroup = group;
      if (group === 'insert') lastInsertSpace = /\s$/.test(text);
    }
    function restoreStep(from, to) {
      to.push(passageState());
      const state = from.pop();
      active.innerHTML = state.inner;
      placeCaret(state.caret);
      boundary = true; lastGroup = null;
    }
    function announceDirty() {
      const value = dirty();
      if (value !== announcedDirty) { announcedDirty = value; send({ type: 'papyrus-inline-dirty', dirty: value }); }
    }
    const feedback = Signal.node('span', { document: doc, className: ['caption', 'inline-document-editor__status'], attributes: { role: 'status', 'aria-live': 'polite' } });
    feedback.hidden = true;
    const defs = [
      ['bold', 'format_bold', 'bold'], ['strike', 'format_strikethrough', 'strike'],
      ['add-p', 'add', 'addParagraph'], ['del-p', 'delete', 'deleteParagraph'],
      ['add-bullet', 'add', 'addBullet'], ['del-bullet', 'delete', 'deleteBullet'],
      ['add-row', 'add', 'addRow'], ['del-row', 'delete', 'deleteRow'],
      ['add-check', 'add', 'addCheck'], ['del-check', 'delete', 'deleteCheck'],
      ['undo', 'undo', 'undo'], ['redo', 'redo', 'redo'], ['save', 'check', 'save'],
      ['cancel', 'close', 'cancel'], ['retry', 'replay', 'retry'],
      ['open-link', 'open_in_new', 'openLink'], ['expand-section', 'unfold_more', 'expandSection'],
      ['collapse-section', 'unfold_less', 'collapseSection'],
    ];
    const actions = defs.map(([command, symbol, label]) => {
      const button = Signal.iconButton({ document: doc, icon: Signal.materialIcon({ document: doc, symbol, encoding: 'base64' }), label: labels[label], title: labels[label], attributes: { 'data-inline-command': command }, onClick: () => { void run(command); } });
      controls[command] = button; return button;
    });
    const group = Signal.actionGroup({ document: doc, layout: 'toolbar', actions });
    const toolbar = Signal.floatingPanel({ document: doc, presentation: 'toolbar', role: 'toolbar', hidden: true, className: ['inline-document-editor', 'inline-edit-toolbar'], attributes: { 'data-papyrus-inline-editor': 'host', 'aria-label': labels.toolbar }, content: [group, feedback] });
    // Issue #1146: the toolbar is application chrome, so it follows the app's
    // colour scheme (palette, light or dark), never the document's own styles.
    function applyChrome(tokens) {
      if (!tokens || typeof tokens !== 'object') return;
      for (const [name, value] of Object.entries(tokens)) {
        if (/^--[A-Za-z0-9_-]+$/.test(name) && typeof value === 'string') toolbar.style.setProperty(name, value);
      }
    }
    applyChrome(options.chrome);
    toolbar.style.position = 'fixed'; toolbar.style.zIndex = '2147483646';
    toolbar.style.insetInlineEnd = 'auto'; toolbar.style.insetBlockEnd = 'auto';
    doc.body.append(toolbar);
    function listen(target, type, fn, capture) {
      target.addEventListener(type, fn, capture); listeners.push(() => target.removeEventListener(type, fn, capture));
    }
    let revealed = null;
    function hiddenNow(element) {
      if (element.hidden) return true;
      const style = win.getComputedStyle(element);
      if (style.display === 'none') return true;
      const parent = element.parentElement;
      return style.visibility === 'hidden' && !(parent && win.getComputedStyle(parent).visibility === 'hidden');
    }
    function reveal() {
      if (revealed) return;
      revealed = [];
      Array.from(doc.body.querySelectorAll('[data-papyrus-anchor]')).forEach(element => {
        if (element.closest(FORBIDDEN) || toolbar.contains(element) || !/\S/.test(element.textContent || '')) return;
        const closedDetails = element.tagName === 'DETAILS' && !element.open;
        if (!closedDetails && !hiddenNow(element)) return;
        const kind = closedDetails ? 'details' : REVEAL_KINDS[element.tagName] || (INLINE.test(element.tagName) ? 'inline' : 'block');
        element.setAttribute(REVEALED, kind);
        if (closedDetails) element.open = true;
        else {
          // Inline !important outranks any rule of the document's stylesheet.
          // Written as attribute text, never through the CSSOM, so restoring
          // the authored attribute is exact in every engine.
          const authored = element.getAttribute('style');
          revealedStyles.set(element, authored);
          element.setAttribute('style', (authored ? authored.replace(/;?\s*$/, ';') : '') + 'display:' + kind + ' !important;visibility:visible !important');
        }
        const label = Signal.node('span', { document: doc, className: ['caption', 'inline-revealed-label'], attributes: { 'data-papyrus-inline-editor': 'revealed-label', 'aria-hidden': 'true' } });
        label.append(Signal.materialIcon({ document: doc, symbol: 'visibility_off', size: 16, encoding: 'base64' }), Signal.node('span', { document: doc, text: labels.hiddenText }));
        const host = /^(TABLE|THEAD|TBODY|TFOOT|TR|UL|OL)$/.test(element.tagName) ? element.querySelector('td,th,li') : element;
        if (host) { if (kind === 'details' && host === element && element.querySelector(':scope > summary')) element.querySelector(':scope > summary').after(label); else host.prepend(label); }
        revealed.push({ element, label, closedDetails });
      });
    }
    function conceal() {
      if (!revealed) return;
      revealed.forEach(({ element, label, closedDetails }) => {
        label.remove(); element.removeAttribute(REVEALED);
        if (closedDetails) element.open = false;
        if (revealedStyles.has(element)) {
          const style = revealedStyles.get(element);
          if (style === null) element.removeAttribute('style'); else element.setAttribute('style', style);
          revealedStyles.delete(element);
        }
      });
      revealed = null;
    }
    function selected() {
      const selection = win.getSelection();
      return !!(active && selection && selection.rangeCount && !selection.isCollapsed && active.contains(selection.anchorNode) && active.contains(selection.focusNode));
    }
    // Issue #1320: the link under the caret, and the section a summary opens.
    function linkAtCaret() {
      const selection = win.getSelection();
      const node = active && selection && selection.rangeCount ? selection.focusNode : null;
      const element = node && (node.nodeType === 1 ? node : node.parentElement);
      const link = element && element.closest('a[href]');
      return link && active.contains(link) ? link : null;
    }
    const sectionOf = summary => summary && tagOf(summary) === 'SUMMARY' && summary.parentElement && tagOf(summary.parentElement) === 'DETAILS' ? summary.parentElement : null;
    let following = false;
    function follow(link) {
      following = true;
      try { link.click(); } finally { following = false; }
    }
    function toggleSection(details) { details.open = !details.open; refresh(); }
    function markIslands() {
      islandsOf(active).forEach((node, index) => { node.setAttribute('contenteditable', 'false'); node.setAttribute(ISLAND, String(index)); });
    }
    function unmarkIslands() {
      if (!active) return;
      active.querySelectorAll('[' + ISLAND + ']').forEach(node => {
        node.removeAttribute(ISLAND); restoreAttributes(node, originals.get(node), true, ['contenteditable']);
      });
    }
    function position() {
      if (!active || toolbar.hidden) return;
      const rect = active.getBoundingClientRect(), box = toolbar.getBoundingClientRect();
      const width = win.innerWidth || doc.documentElement.clientWidth, height = win.innerHeight || doc.documentElement.clientHeight;
      toolbar.style.left = Math.round(Math.max(8, Math.min(rect.left, width - box.width - 8))) + 'px';
      toolbar.style.top = Math.round(Math.max(8, Math.min(rect.top - box.height - 8 >= 8 ? rect.top - box.height - 8 : rect.bottom + 8, height - box.height - 8))) + 'px';
    }
    function refresh() {
      if (destroyed) return;
      toolbar.hidden = !enabled || !active;
      const selection = enabled && selected();
      if (selection) savedSelection = win.getSelection().getRangeAt(0).cloneRange();
      ['bold', 'strike'].forEach(command => { controls[command].hidden = !selection; controls[command].disabled = !enabled || !!pending; });
      ['add-p', 'del-p', 'add-bullet', 'del-bullet', 'add-row', 'del-row', 'add-check', 'del-check'].forEach(command => {
        controls[command].hidden = !structuralEdit(active, command, labels, originals, inheritedLocks); controls[command].disabled = !enabled || !!pending;
      });
      const link = enabled && linkAtCaret(), section = enabled && sectionOf(active);
      controls['open-link'].hidden = !link;
      controls['expand-section'].hidden = !section || section.open;
      controls['collapse-section'].hidden = !section || !section.open;
      ['open-link', 'expand-section', 'collapse-section'].forEach(command => { controls[command].disabled = !enabled; });
      ['undo', 'redo'].forEach(command => { controls[command].disabled = !enabled || !!pending || !(local[command].length || history[command]); });
      controls.save.disabled = !enabled || !!pending || !dirty(); controls.cancel.disabled = !enabled || !!pending;
      controls.retry.hidden = !error; controls.retry.disabled = !enabled || !!pending;
      feedback.setAttribute('role', error ? 'alert' : 'status');
      feedback.textContent = pending ? labels.saving : error || (dirty() ? labels.unsaved : '');
      feedback.hidden = !feedback.textContent;
      toolbar.setAttribute('aria-busy', String(!!pending)); announceDirty(); position();
    }
    function deactivate(keepRevealed = false) {
      unmarkIslands();
      if (active) restoreAttributes(active, originals.get(active), false);
      if (!keepRevealed) conceal();
      active = null; baseline = ''; baselineInner = ''; savedSelection = null; failedEdit = null; error = ''; resetLocal(); refresh();
    }
    function setEnabled(value) {
      if (destroyed || typeof value !== 'boolean') return false;
      if (enabled === value) return true;
      enabled = value;
      if (!enabled) {
        unmarkIslands();
        if (active) restoreAttributes(active, originals.get(active), false);
        savedSelection = null;
        // The parent normally settles first. If suspension races a draft,
        // retain it read-only rather than discarding or transmitting it.
        if (!dirty()) deactivate();
        else { conceal(); refresh(); }
      } else {
        if (active) {
          reveal(); markIslands();
          active.setAttribute('contenteditable', 'true'); active.setAttribute('spellcheck', 'true'); active.setAttribute('data-papyrus-inline-active', '');
        }
        refresh();
      }
      return true;
    }
    async function activate(element) {
      if (destroyed || !enabled || !isEligible(element, originals, inheritedLocks)) return false;
      if (active === element) return true;
      if (active && !(await commit())) return false;
      if (destroyed || !enabled) return false;
      deactivate(true);
      win.dispatchEvent(new win.CustomEvent('papyrus-inline-activate'));
      reveal();
      active = element;
      markIslands();
      baseline = serialize(); baselineInner = cleanClone(active, originals).innerHTML; resetLocal();
      active.setAttribute('contenteditable', 'true'); active.setAttribute('spellcheck', 'true'); active.setAttribute('data-papyrus-inline-active', '');
      active.focus({ preventScroll: true }); refresh(); return true;
    }
    function receive(result) {
      if (destroyed || !pending || !result || result.type !== 'papyrus-inline-result' || result.documentId !== binding.documentId || result.renderId !== binding.renderId || result.seq !== pending.seq || typeof result.saved !== 'boolean') return false;
      const request = pending; pending = null;
      if (result.saved) {
        error = '';
        if (request.operation !== 'replace') failedEdit = null;
        if (request.operation === 'replace') {
          resetLocal();
          baseline = request.html;
          baselineInner = request.inner;
        }
      } else {
        error = String(result.error || labels.error);
        if (request.operation !== 'replace') failedEdit = { anchor_id: request.anchor_id, operation: request.operation, ...(request.html != null ? { html: request.html } : {}) };
      }
      refresh(); request.resolve(result.saved); return true;
    }
    function request(edit) {
      if (destroyed || !enabled || pending) return Promise.resolve(false);
      return new Promise(resolve => {
        pending = { ...edit, seq: ++seq, resolve }; error = ''; refresh();
        const message = { type: 'papyrus-inline-edit', seq, anchor_id: edit.anchor_id, operation: edit.operation };
        if (edit.operation !== 'delete') message.html = edit.html;
        try { send(message); } catch (failure) { receive({ ...binding, type: 'papyrus-inline-result', seq, saved: false, error: failure.message }); }
      });
    }
    function commit() {
      if (destroyed || !enabled) return Promise.resolve(false);
      if (committing) return committing;
      committing = (async () => {
        if (pending && !(await new Promise(resolve => {
          const prior = pending.resolve; pending.resolve = value => { prior(value); resolve(value); };
        }))) return false;
        while (!destroyed && enabled && active && serialize() !== baseline) {
          if (!(await request({ anchor_id: active.getAttribute('data-papyrus-anchor'), operation: 'replace', html: serialize(), inner: cleanClone(active, originals).innerHTML }))) return false;
        }
        if (enabled && failedEdit) {
          if (!(await request(failedEdit))) return false;
          deactivate();
        }
        return !destroyed && enabled;
      })().finally(() => { committing = null; });
      return committing;
    }
    function cancel() {
      if (destroyed || pending) return false;
      if (active && serialize() !== baseline) active.innerHTML = baselineInner;
      deactivate(); announceDirty(); return true;
    }
    async function run(command) {
      if (destroyed || !enabled || !active || pending) return false;
      if (command === 'cancel') return cancel();
      if (command === 'save' || command === 'retry') return commit();
      if (command === 'open-link') { const link = linkAtCaret(); if (link) follow(link); return !!link; }
      if (command === 'expand-section' || command === 'collapse-section') {
        const section = sectionOf(active);
        if (!section || section.open === (command === 'expand-section')) return false;
        toggleSection(section); return true;
      }
      if (command === 'bold' || command === 'strike') {
        if (savedSelection && active.contains(savedSelection.commonAncestorContainer)) {
          const selection = win.getSelection(); selection.removeAllRanges(); selection.addRange(savedSelection);
        }
        if (!selected()) return false;
        standaloneStep();
        doc.execCommand(command === 'bold' ? 'bold' : 'strikeThrough', false, null); refresh(); return true;
      }
      if (command === 'undo' || command === 'redo') {
        const [from, to] = command === 'undo' ? [local.undo, local.redo] : [local.redo, local.undo];
        if (from.length) { restoreStep(from, to); refresh(); return true; }
        if (!history[command] || !(await commit()) || !enabled) return false;
        send({ type: 'papyrus-history-shortcut', key: 'z', ctrlKey: !historyUsesMeta, metaKey: historyUsesMeta, shiftKey: command === 'redo', altKey: false }); return true;
      }
      if (!(await commit()) || !enabled || !active) return false;
      const edit = structuralEdit(active, command, labels, originals, inheritedLocks);
      if (!edit) return false;
      const saved = await request(edit);
      if (saved) deactivate();
      return saved;
    }
    function candidate(target, includeDisabled = false) {
      if (destroyed || (!enabled && !includeDisabled)) return null;
      const element = target && (target.nodeType === 1 ? target : target.parentElement);
      if (!element || toolbar.contains(element) || element.closest(FORBIDDEN + ',input')) return null;
      const found = blockOf(element);
      return isEligible(found, originals, inheritedLocks) ? found : null;
    }
    listen(toolbar, 'mousedown', event => { if (event.target.closest('button')) event.preventDefault(); });
    listen(doc, 'mousedown', event => {
      if (!enabled) return;
      if (toolbar.contains(event.target)) return;
      // Cmd/Ctrl+click on a link or summary opens it instead (issue #1320).
      if ((event.metaKey || event.ctrlKey) && event.target.closest && event.target.closest('a[href],summary')) return;
      const next = candidate(event.target);
      if (next === active) { if (active) boundary = true; return; }
      if (next) {
        if (dirty()) { event.preventDefault(); void activate(next); }
        else { void activate(next); }
      }
    });
    // Issue #1320: a plain click on link text or a summary edits it, so the
    // canvas link handler and the disclosure toggle must not see it.
    listen(win, 'click', event => {
      if (following || !enabled) return;
      const element = event.target && (event.target.nodeType === 1 ? event.target : event.target.parentElement);
      if (!element || toolbar.contains(element)) return;
      const link = element.closest('a[href]'), summary = element.closest('summary');
      if (!link && !summary) return;
      if (!(active && active.contains(element)) && !candidate(element)) return;
      if (event.metaKey || event.ctrlKey) {
        if (!link && sectionOf(summary)) { event.preventDefault(); toggleSection(sectionOf(summary)); }
        return;
      }
      event.preventDefault(); event.stopPropagation();
    }, true);
    listen(doc, 'input', event => { if (enabled && active && active.contains(event.target)) { error = ''; refresh(); } });
    listen(doc, 'selectionchange', refresh);
    listen(doc, 'focusout', () => {
      Promise.resolve().then(() => {
        if (!destroyed && enabled && active && !active.contains(doc.activeElement) && !toolbar.contains(doc.activeElement)) void commit().then(saved => { if (saved && active && !active.contains(doc.activeElement) && !toolbar.contains(doc.activeElement)) deactivate(); });
      });
    });
    listen(doc, 'paste', event => {
      if (!enabled) { if (candidate(event.target, true)) event.preventDefault(); return; }
      if (!active || !active.contains(event.target)) return;
      event.preventDefault();
      if (pending && pending.operation !== 'replace') return;
      const selection = win.getSelection();
      if (selection && selection.rangeCount && active.contains(selection.anchorNode) && active.contains(selection.focusNode)) {
        standaloneStep();
        const range = selection.getRangeAt(0), text = doc.createTextNode(event.clipboardData.getData('text/plain'));
        range.deleteContents(); range.insertNode(text); range.setStartAfter(text); range.collapse(true);
        selection.removeAllRanges(); selection.addRange(range); refresh();
      }
    });
    listen(doc, 'drop', event => {
      if (active && active.contains(event.target) && !(event.dataTransfer && event.dataTransfer.files.length)) event.preventDefault();
    });
    listen(doc, 'beforeinput', event => {
      if (!enabled && candidate(event.target, true)) { event.preventDefault(); return; }
      if (!active || !active.contains(event.target)) return;
      if ((pending && pending.operation !== 'replace') || ['insertParagraph', 'insertLineBreak'].includes(event.inputType)) { event.preventDefault(); return; }
      // The browser's own undo would not know these steps; route it to ours.
      if (event.inputType === 'historyUndo' || event.inputType === 'historyRedo') {
        event.preventDefault(); void run(event.inputType === 'historyRedo' ? 'redo' : 'undo'); return;
      }
      if (enabled && !pending) inputStep(event);
    });
    listen(doc, 'keydown', event => {
      if (!enabled || !active || !(active.contains(event.target) || toolbar.contains(event.target))) return;
      const key = String(event.key || '').toLowerCase();
      if ((event.ctrlKey || event.metaKey) && !event.altKey && key === 's') { event.preventDefault(); event.stopPropagation(); void commit(); }
      else if ((event.ctrlKey || event.metaKey) && !event.altKey && (key === 'z' || key === 'y')) { event.preventDefault(); event.stopPropagation(); void run(key === 'y' || event.shiftKey ? 'redo' : 'undo'); }
      else if (event.key === 'Escape') { event.preventDefault(); cancel(); }
      else if (/^(Arrow(Left|Right|Up|Down)|Home|End|PageUp|PageDown)$/.test(event.key)) boundary = true;
      else if (event.key === 'Enter' && active.contains(event.target)) event.preventDefault();
      // Issue #1320: in a summary, Space would open or close the section and
      // never reach the text, so the editor types it itself.
      else if (event.key === ' ' && !event.ctrlKey && !event.metaKey && !event.altKey && sectionOf(active) && active.contains(event.target) && !pending) {
        event.preventDefault();
        inputStep({ inputType: 'insertText', data: ' ' });
        doc.execCommand('insertText', false, ' ');
      }
    });
    listen(win, 'scroll', position, true); listen(win, 'resize', position);
    listen(win, 'message', event => {
      if (event.source !== win.parent || !event.data) return;
      const value = event.data;
      if (value.type === 'papyrus-history-state') { history = { undo: !!value.undo, redo: !!value.redo }; refresh(); return; }
      if (value.documentId !== binding.documentId || value.renderId !== binding.renderId) return;
      if (value.type === 'papyrus-inline-result') receive(value);
      else if (value.type === 'papyrus-inline-flush') void (enabled ? commit() : Promise.resolve(!dirty())).then(saved => send({ type: 'papyrus-inline-flushed', requestId: value.requestId, saved }));
      else if (value.type === 'papyrus-inline-cancel') cancel();
      else if (value.type === 'papyrus-inline-enabled') setEnabled(value.enabled);
      else if (value.type === 'papyrus-inline-chrome') applyChrome(value.chrome);
    });
    const controller = {
      binding, commit, cancel, receive, dirty, activate, run, setEnabled,
      state: () => ({ active, pending: !!pending, error, dirty: dirty(), destroyed, enabled }),
      destroy() {
        if (destroyed) return;
        const request = pending; pending = null; destroyed = true;
        listeners.forEach(remove => remove());
        if (active) {
          if (serialize() !== baseline) active.innerHTML = baselineInner;
          unmarkIslands();
          restoreAttributes(active, originals.get(active), false);
        }
        conceal();
        active = null; savedSelection = null; error = ''; resetLocal(); toolbar.remove();
        doc.querySelectorAll('[data-papyrus-inline-editor]').forEach(node => node.remove());
        if (instances.get(doc) === controller) instances.delete(doc);
        if (request) request.resolve(false);
      },
    };
    instances.set(doc, controller);
    send({ type: 'papyrus-inline-ready' }); send({ type: 'papyrus-inline-dirty', dirty: false });
    return controller;
  }
  return { install, isEligible, coverage, snapshotAttributes, cleanClone, structuralEdit };
});
