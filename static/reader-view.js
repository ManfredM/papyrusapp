// REQ-PAP-385 / REQ-PAP-386 / DET-PAP-382 (issues #1484, #1515): Recipient
// view inside the author's document frame. It shows what recipients of this
// document will be able to fill in or write in, and offers one direct action
// to open or lock a selected part.
//
// REQ-PAP-382 / DET-PAP-388 (issue #1515): the same file, in a received
// document's frame, lets the recipient write in the open text blocks.
//
// Everything the author side adds to the frame is presentation: three
// editor-owned attributes and one toolbar, all removed again when Recipient
// view switches off. Nothing here writes the document; the editor sends the
// action to the direct route (DET-PAP-387), which decides from the stored body.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusReaderView = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  const OPEN = 'data-papyrus-open';
  const LOCKED = 'data-papyrus-locked';
  const ANCHOR = 'data-papyrus-anchor';
  const MARK = 'data-papyrus-reader-open';
  const DIM = 'data-papyrus-reader-dim';
  const SELECTED = 'data-papyrus-reader-selected';
  const OWNED = [MARK, DIM, SELECTED];
  const RECIPIENT_TEXT = 'data-papyrus-recipient-text';
  const RECIPIENT_LOCKED = 'data-papyrus-recipient-locked';
  const PLACEHOLDER = 'data-papyrus-placeholder';
  const EMPTY = 'data-papyrus-empty';
  const CONTROLS = new Set(['INPUT', 'SELECT', 'TEXTAREA']);
  const SKIP = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'LINK', 'META']);
  // REQ-PAP-383: the elements whose own text a recipient may write, and the
  // content that keeps an element from being one. Twin of src/reader_access.rs.
  const TEXT_BLOCK = new Set(['P', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'LI', 'TD', 'TH', 'DT', 'DD', 'CAPTION',
    'FIGCAPTION', 'BLOCKQUOTE', 'PRE', 'DIV', 'SECTION', 'ARTICLE', 'ASIDE', 'HEADER', 'FOOTER', 'ADDRESS', 'LABEL', 'SUMMARY']);
  const NOT_TEXT = new Set(['INPUT', 'SELECT', 'TEXTAREA', 'BUTTON', 'IMG', 'PICTURE', 'VIDEO', 'AUDIO', 'CANVAS', 'SVG',
    'IFRAME', 'OBJECT', 'EMBED', 'SCRIPT', 'STYLE', 'TEMPLATE']);
  // Parts an author can select: the nearest of these around the click.
  const PART = 'input,select,textarea,td,th,li,p,h1,h2,h3,h4,h5,h6,figure,figcaption,blockquote,pre,dt,dd,table,ul,ol,dl,section,article,aside,header,footer,div';
  // Papyrus's own additions to the frame are never parts of the document: the
  // comment button and box (whose text field counted as an open field before
  // issue #1515), the image-drop marker and embed shells.
  const CHROME = '[data-papyrus-inline-editor],[data-helper-occupancy],[data-papyrus-reader-view],[data-papyrus-comment-ui],[data-papyrus-image-drop-marker],[data-papyrus-embed-shell]';
  const ANCHOR_RE = /^[0-9a-f]{16}$/;

  function tag(element) { return String(element.tagName || '').toUpperCase(); }
  function children(element) { return Array.from(element.children || []); }
  function each(element, visit) {
    for (const child of children(element)) {
      if (SKIP.has(tag(child))) continue;
      visit(child);
      each(child, visit);
    }
  }
  function descendants(element) { const out = []; each(element, child => out.push(child)); return out; }
  function isControl(element) {
    if (!CONTROLS.has(tag(element)) || element.disabled || element.hasAttribute('disabled')) return false;
    return !(tag(element) === 'INPUT' && String(element.type || element.getAttribute('type') || '').toLowerCase() === 'hidden');
  }
  function isChrome(element) {
    return typeof element.closest === 'function' && !!element.closest(CHROME);
  }
  function tokens(value) { return String(value || '').split(/[\t\n\f\r ]+/).filter(token => token && token.length <= 128); }

  /** Whether some mark of the document names a slice (REQ-PAP-383). */
  function slicesDeclared(body) {
    return descendants(body).some(element => element.hasAttribute(OPEN) && tokens(element.getAttribute(OPEN)).length > 0);
  }

  /** 'open', 'locked' or 'fixed': the nearest mark decides (DET-PAP-381). */
  function access(element, declared) {
    for (let node = element; node && node.getAttribute; node = node.parentElement) {
      if (node.hasAttribute(LOCKED)) return 'locked';
      if (node.hasAttribute(OPEN)) return 'open';
    }
    return isControl(element) && !declared ? 'open' : 'fixed';
  }

  function textBlockShape(element) {
    if (!TEXT_BLOCK.has(tag(element))) return false;
    const inside = [];
    (function walk(node) { for (const child of children(node)) { inside.push(child); walk(child); } })(element);
    return !inside.some(child => TEXT_BLOCK.has(tag(child)) || NOT_TEXT.has(tag(child)));
  }
  function anchorOf(element) {
    const value = element.getAttribute(ANCHOR);
    return value && ANCHOR_RE.test(value) ? value : null;
  }

  /** The open text blocks a recipient may write in, in document order. */
  function openTextBlocks(body) {
    const declared = slicesDeclared(body);
    const inDocument = documentFilter(body);
    return descendants(body).filter(element => inDocument(element) && textBlockShape(element)
      && anchorOf(element) && access(element, declared) === 'open');
  }

  /**
   * Whether an element belongs to the stored document. Every element of a
   * stored body carries a durable anchor and nothing Papyrus adds to the frame
   * does, so once the body is anchored only anchored elements count; this holds
   * however late Papyrus's own boxes are built (WebKit, issue #1515).
   */
  function documentFilter(body) {
    const anchored = descendants(body).some(element => anchorOf(element));
    return element => !isChrome(element) && (!anchored || !!anchorOf(element));
  }

  /** The open parts: open elements whose parent is not open. */
  function readerOpenElements(body) {
    const declared = slicesDeclared(body);
    const inDocument = documentFilter(body);
    const result = [];
    each(body, element => {
      if (!inDocument(element) || access(element, declared) !== 'open') return;
      const parent = element.parentElement;
      if (parent && parent !== body && access(parent, declared) === 'open') return;
      result.push(element);
    });
    return result;
  }

  /** The largest parts holding no open element: these are dimmed. */
  function dimmedParts(body, open) {
    const openSet = new Set(open);
    const holdsOpen = element => open.some(part => part !== element && element.contains(part));
    const result = [];
    (function visit(element) {
      for (const child of children(element)) {
        if (SKIP.has(tag(child)) || isChrome(child) || openSet.has(child)) continue;
        if (holdsOpen(child)) visit(child);
        else result.push(child);
      }
    })(body);
    return result;
  }

  function isInheritedLocked(element, inheritedSet) {
    if (!inheritedSet || !inheritedSet.size) return false;
    for (let node = element; node && node.getAttribute; node = node.parentElement) {
      if (node.hasAttribute(OPEN) && !node.hasAttribute(LOCKED)) return false;
      const anchor = anchorOf(node);
      if (anchor && inheritedSet.has(anchor)) return true;
    }
    return false;
  }

  function containsInheritedLock(element, inheritedSet) {
    if (!inheritedSet || !inheritedSet.size) return false;
    return [element, ...descendants(element)].some(node => {
      const anchor = anchorOf(node);
      return anchor && inheritedSet.has(anchor);
    });
  }

  /**
   * DET-PAP-382: what the toolbar offers for one part. `caption` names a
   * label key, `action` is 'open', 'lock' or null, never something the direct
   * route cannot do.
   */
  function partAction(part, body, inheritedSet = null) {
    if (inheritedSet && inheritedSet.size && (isInheritedLocked(part, inheritedSet) || containsInheritedLock(part, inheritedSet))) {
      return { caption: 'lockedByOriginal', action: null };
    }
    const declared = slicesDeclared(body);
    const hasAnchor = !!anchorOf(part);
    if (access(part, declared) === 'open') return { caption: 'label', action: hasAnchor ? 'lock' : null };
    const inside = [part, ...descendants(part)];
    const holdsControl = inside.some(element => CONTROLS.has(tag(element)) && isControl(element));
    const holdsText = inside.some(textBlockShape);
    if (!holdsControl && !holdsText) return { caption: 'nothing', action: null };
    if (holdsControl && declared) return { caption: 'askField', action: null };
    return { caption: 'locked', action: hasAnchor ? 'open' : null };
  }

  /** The element as the document has it, without anything Recipient view added. */
  function cleanHtml(element) {
    const clone = element.cloneNode(true);
    [clone, ...Array.from(clone.querySelectorAll('*'))].forEach(node => OWNED.forEach(name => node.removeAttribute(name)));
    return clone.outerHTML;
  }

  function install(doc, options = {}) {
    const win = options.window || root;
    const post = options.post || (message => win.parent.postMessage(message, '*'));
    const Signal = options.Signal || root.PapyrusSignal;
    let enabled = false, labels = {}, selected = null, offer = null, toolbar = null, caption = null, button = null;
    let inheritedSet = new Set(Array.isArray(options.inheritedLocks) ? options.inheritedLocks : []);

    function disableInheritedLockedFields() {
      if (!inheritedSet.size) return;
      each(doc.body, element => {
        if (CONTROLS.has(tag(element)) && isControl(element) && isInheritedLocked(element, inheritedSet)) {
          element.disabled = true;
          element.setAttribute('disabled', '');
          element.setAttribute(RECIPIENT_LOCKED, '');
        }
      });
    }
    disableInheritedLockedFields();

    function clear() {
      each(doc.body, element => OWNED.forEach(name => element.removeAttribute(name)));
      selected = null;
      if (toolbar) toolbar.hidden = true;
    }
    function paint() {
      clear();
      if (!enabled) return;
      const open = readerOpenElements(doc.body);
      open.forEach(element => element.setAttribute(MARK, ''));
      dimmedParts(doc.body, open).forEach(element => element.setAttribute(DIM, ''));
      post({ type: 'papyrus-reader-view-count', count: open.length });
    }
    function ensureToolbar() {
      if (toolbar || !Signal) return;
      caption = doc.createElement('p');
      caption.className = 'caption';
      toolbar = Signal.floatingPanel({ document: doc, presentation: 'toolbar', role: 'toolbar', hidden: true,
        attributes: { 'data-papyrus-reader-view': 'toolbar' }, content: [caption] });
      toolbar.style.position = 'fixed';
      toolbar.style.zIndex = '2147483646';
      toolbar.style.insetInlineEnd = 'auto';
      toolbar.style.insetBlockEnd = 'auto';
      doc.body.append(toolbar);
    }
    function position() {
      if (!toolbar || !selected) return;
      const rect = selected.getBoundingClientRect(), box = toolbar.getBoundingClientRect();
      const width = doc.documentElement.clientWidth, height = doc.documentElement.clientHeight;
      toolbar.style.left = Math.round(Math.max(8, Math.min(rect.left, width - box.width - 8))) + 'px';
      const above = rect.top - box.height - 8;
      toolbar.style.top = Math.round(Math.max(8, Math.min(above >= 8 ? above : rect.bottom + 8, height - box.height - 8))) + 'px';
    }
    function select(element) {
      if (selected) selected.removeAttribute(SELECTED);
      // An open part is selected whole, so Lock applies to what is outlined.
      const open = readerOpenElements(doc.body);
      const openPart = open.find(part => part === element || part.contains(element));
      selected = openPart || element;
      selected.setAttribute(SELECTED, '');
      offer = partAction(selected, doc.body, inheritedSet);
      ensureToolbar();
      if (!toolbar) return;
      caption.textContent = labels[offer.caption] || '';
      if (button) { button.remove(); button = null; }
      if (offer.action) {
        // One quiet Signal button with its Material lock symbol: the action
        // this part offers, rebuilt for each selection.
        button = Signal.button({ document: doc, variant: 'quiet', text: offer.action === 'lock' ? labels.lock : labels.open,
          leadingSymbol: offer.action === 'lock' ? 'lock' : 'lock_open_right', onClick: () => act() });
        toolbar.append(button);
      }
      toolbar.hidden = false;
      position();
    }
    function act() {
      if (!selected || !offer || !offer.action) return;
      const anchor = anchorOf(selected);
      if (!anchor) return;
      post({ type: 'papyrus-reader-access', open: offer.action === 'open', anchor });
      if (toolbar) toolbar.hidden = true;
    }
    function onClick(event) {
      if (!enabled) return;
      const target = event.target;
      if (!target || typeof target.closest !== 'function' || isChrome(target)) return;
      let part = target.closest(PART);
      if (!part || part === doc.body || !doc.body.contains(part)) return;
      // Issue #1515: a click inside the selected part widens the selection to
      // the part around it, so a whole list, table or section can be chosen.
      if (selected && selected.contains(part)) {
        const outer = selected.parentElement && selected.parentElement.closest ? selected.parentElement.closest(PART) : null;
        if (outer && outer !== doc.body && doc.body.contains(outer)) part = outer;
      }
      event.preventDefault();
      event.stopPropagation();
      select(part);
    }
    function onMessage(event) {
      if (event.source !== win.parent || !event.data || event.data.type !== 'papyrus-reader-view') return;
      enabled = !!event.data.enabled;
      labels = event.data.labels || {};
      if (Array.isArray(event.data.inheritedLocks)) {
        inheritedSet = new Set(event.data.inheritedLocks);
        disableInheritedLockedFields();
      }
      paint();
    }
    doc.addEventListener('click', onClick, true);
    if (typeof win.addEventListener === 'function') {
      win.addEventListener('message', onMessage);
      win.addEventListener('scroll', position, { passive: true });
    }
    return {
      setEnabled(value, nextLabels) { enabled = !!value; labels = nextLabels || labels; paint(); },
      select,
      destroy() {
        doc.removeEventListener('click', onClick, true);
        if (typeof win.removeEventListener === 'function') {
          win.removeEventListener('message', onMessage);
          win.removeEventListener('scroll', position);
        }
        enabled = false; clear();
        if (toolbar) toolbar.remove();
      },
    };
  }

  /** The recipient's text of one block as plain text, without the trailing newline. */
  function blockText(element) {
    const raw = typeof element.innerText === 'string' ? element.innerText : element.textContent;
    return String(raw || '').replace(/\r/g, '').replace(/\n$/, '');
  }

  /** Show plain text with its line breaks, without reading it as markup. */
  function setBlockText(doc, block, text) {
    while (block.firstChild) block.removeChild(block.firstChild);
    String(text).split('\n').forEach((line, index) => {
      if (index) block.appendChild(doc.createElement('br'));
      if (line) block.appendChild(doc.createTextNode(line));
    });
  }

  /**
   * DET-PAP-388: make the open text blocks of a received document editable,
   * apply the recipient's stored text, and disable locked fields.
   */
  function installRecipient(doc, options = {}) {
    const win = options.window || root;
    const post = options.post || (message => win.parent.postMessage(message, '*'));
    const stored = options.text && typeof options.text === 'object' ? options.text : {};
    const placeholder = typeof options.placeholder === 'string' ? options.placeholder : '';
    const quiet = Number.isFinite(options.quietMs) ? options.quietMs : 400;
    const setTimer = options.setTimeout || ((fn, ms) => win.setTimeout(fn, ms));
    const clearTimer = options.clearTimeout || (id => win.clearTimeout(id));
    const body = doc.body;
    const declared = slicesDeclared(body);
    const blocks = openTextBlocks(body);
    const authored = new Map();
    const timers = new Map();

    function markEmpty(block) {
      if (blockText(block) === '') block.setAttribute(EMPTY, ''); else block.removeAttribute(EMPTY);
    }
    function send(block) {
      const anchor = anchorOf(block);
      timers.delete(block);
      const text = blockText(block);
      post({ type: 'papyrus-recipient-text', anchor, text: text === authored.get(block) ? null : text });
    }
    for (const block of blocks) {
      const anchor = anchorOf(block);
      authored.set(block, blockText(block));
      if (typeof stored[anchor] === 'string') setBlockText(doc, block, stored[anchor]);
      block.setAttribute('contenteditable', 'plaintext-only');
      block.setAttribute(RECIPIENT_TEXT, '');
      block.setAttribute(PLACEHOLDER, placeholder);
      markEmpty(block);
      block.addEventListener('input', () => {
        markEmpty(block);
        if (timers.has(block)) clearTimer(timers.get(block));
        timers.set(block, setTimer(() => send(block), quiet));
      });
      block.addEventListener('blur', () => {
        if (!timers.has(block)) return;
        clearTimer(timers.get(block));
        send(block);
      });
      block.addEventListener('keydown', event => {
        // A line break, never a form submission.
        if (event.key === 'Enter') event.stopPropagation();
      });
      block.addEventListener('paste', event => {
        const data = event.clipboardData && event.clipboardData.getData('text/plain');
        if (typeof data !== 'string') return;
        event.preventDefault();
        if (typeof doc.execCommand === 'function') doc.execCommand('insertText', false, data);
      });
    }
    // A locked field is fixed for the recipient (REQ-PAP-382/383).
    const locked = [];
    each(body, element => {
      if (CONTROLS.has(tag(element)) && isControl(element) && access(element, declared) === 'locked') {
        element.disabled = true;
        element.setAttribute('disabled', '');
        element.setAttribute(RECIPIENT_LOCKED, '');
        locked.push(element);
      }
    });
    return { blocks, locked };
  }

  return { readerOpenElements, dimmedParts, cleanHtml, install, installRecipient, partAction, access, openTextBlocks,
    slicesDeclared, textBlockShape, isInheritedLocked, containsInheritedLock, MARK, DIM, SELECTED, RECIPIENT_TEXT };
});
