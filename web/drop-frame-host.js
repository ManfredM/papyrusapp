// Guest document iframe host (REQ-PAP-452, DET-PAP-476, issue #2055, issue #2097).
// Boots synchronously in <head> inside an opaque-origin sandboxed srcdoc iframe,
// exposes window.papyrus.state before document scripts execute, prevents
// non-editable drops and form submissions, and syncs live form snapshots with
// the parent PapyrusDropGuest controller via postMessage.
(function () {
  'use strict';

  const CONTROLS = new Set(['INPUT', 'SELECT', 'TEXTAREA']);
  let currentEditMode = 'fill_open_parts';
  let currentOpenPolicy = { default_all_slices: false, slices: [], text_anchors: [] };
  let currentState = {};
  let currentText = {};
  let currentPlaceholder = 'Type here…';
  let currentFullBody = '';
  let parentTargetOrigin = '*';
  let isSyncingFromParent = false;
  let guardsInstalled = false;
  let recipientBinding = null;
  const stateListeners = new Set();

  function cloneJson(v) {
    try { return JSON.parse(JSON.stringify(v)); } catch (_) { return {}; }
  }

  function isPlainObject(v) {
    return Boolean(v) && typeof v === 'object' && !Array.isArray(v);
  }

  function sliceAllowed(slice) {
    if (!slice || typeof slice !== 'string' || slice.length > 128) return false;
    if (currentEditMode === 'full_edit') return true;
    if (currentOpenPolicy.default_all_slices) return true;
    const first = slice.split('.')[0];
    if (!first) return false;
    return Array.isArray(currentOpenPolicy.slices)
      && (currentOpenPolicy.slices.includes(first) || currentOpenPolicy.slices.includes(slice));
  }

  function postToParent(msg) {
    if (window.parent && window.parent !== window) {
      window.parent.postMessage(msg, parentTargetOrigin || '*');
    }
  }

  function notifyStateListeners() {
    const snap = cloneJson(currentState);
    for (const fn of stateListeners) {
      try { fn(snap); } catch (_) {}
    }
  }

  function installPapyrusApi() {
    window.papyrus = window.papyrus || {};
    window.papyrus.state = {
      get() {
        return cloneJson(currentState);
      },
      set(path, value) {
        const key = Array.isArray(path) ? String(path[0] || '') : String(path || '');
        if (!sliceAllowed(key)) {
          return Promise.resolve({ saved: false, ok: false, reason: 'locked by the author' });
        }
        if (Array.isArray(path) && path.length > 1) {
          let cursor = currentState;
          for (let i = 0; i < path.length - 1; i += 1) {
            const seg = String(path[i] || '');
            if (!cursor[seg] || typeof cursor[seg] !== 'object' || Array.isArray(cursor[seg])) {
              cursor[seg] = {};
            }
            cursor = cursor[seg];
          }
          cursor[String(path[path.length - 1] || '')] = value;
        } else {
          currentState[key] = value;
        }
        notifyStateListeners();
        const payload = {
          type: 'papyrus-drop-state',
          state: cloneJson(currentState),
          form_fields: document.body ? collectFormFields() : [],
        };
        if (currentEditMode === 'full_edit' && document.body) {
          currentFullBody = serializeBodyHtml();
          payload.body_html = currentFullBody;
        }
        postToParent(payload);
        return Promise.resolve({ saved: true, ok: true });
      },
      delete(path) {
        const key = Array.isArray(path) ? String(path[0] || '') : String(path || '');
        if (!sliceAllowed(key)) {
          return Promise.resolve({ saved: false, ok: false, reason: 'locked by the author' });
        }
        if (Array.isArray(path) && path.length > 1) {
          let cursor = currentState;
          for (let i = 0; i < path.length - 1; i += 1) {
            const seg = String(path[i] || '');
            if (!cursor[seg] || typeof cursor[seg] !== 'object') {
              cursor = null;
              break;
            }
            cursor = cursor[seg];
          }
          if (cursor && typeof cursor === 'object') {
            delete cursor[String(path[path.length - 1] || '')];
          }
        } else {
          delete currentState[key];
        }
        notifyStateListeners();
        const payload = {
          type: 'papyrus-drop-state',
          state: cloneJson(currentState),
          form_fields: document.body ? collectFormFields() : [],
        };
        if (currentEditMode === 'full_edit' && document.body) {
          currentFullBody = serializeBodyHtml();
          payload.body_html = currentFullBody;
        }
        postToParent(payload);
        return Promise.resolve({ saved: true, ok: true });
      },
      onChange(cb) {
        if (typeof cb === 'function') stateListeners.add(cb);
        return () => stateListeners.delete(cb);
      },
    };
    window.papyrus.chat = {
      send() {
        const error = new Error('not-available');
        error.reason = 'not-available';
        return Promise.reject(error);
      },
    };
  }

  let autoFieldCounter = 0;

  function controlCandidateName(el) {
    return el.getAttribute('data-papyrus-field')
      || el.getAttribute('data-field')
      || el.getAttribute('data-key')
      || el.getAttribute('name')
      || el.id
      || el.getAttribute('data-papyrus-auto-field')
      || '';
  }

  function controlSliceName(el) {
    let node = el;
    while (node && node.getAttribute) {
      if (node.hasAttribute('data-papyrus-locked')) {
        return currentEditMode === 'fill_open_parts' ? null : (controlCandidateName(el) || null);
      }
      if (node.hasAttribute('data-papyrus-open')) {
        const tokens = String(node.getAttribute('data-papyrus-open') || '').trim().split(/\s+/).filter(Boolean);
        if (tokens.length > 0) {
          const explicit = controlCandidateName(el);
          if (explicit && tokens.some((tok) => explicit === tok || explicit.startsWith(`${tok}.`))) {
            return explicit;
          }
          return tokens[0];
        }
        break;
      }
      node = node.parentElement;
    }
    const candidate = controlCandidateName(el);
    return sliceAllowed(candidate) ? candidate : null;
  }

  function resolveControlLabel(el) {
    const cleanText = (node) => {
      if (!node) return '';
      const clone = node.cloneNode(true);
      if (clone.querySelectorAll) {
        for (const sub of Array.from(clone.querySelectorAll('input, select, textarea'))) {
          sub.remove();
        }
      }
      return String(clone.textContent || '').replace(/\s+/g, ' ').trim();
    };

    const elId = el.id ? String(el.id) : '';
    if (elId && document.body) {
      for (const lbl of Array.from(document.body.querySelectorAll('label[for]'))) {
        if (lbl.getAttribute('for') === elId) {
          const text = cleanText(lbl);
          if (text) return text;
        }
      }
    }
    const wrappedLabel = el.closest ? el.closest('label') : null;
    if (wrappedLabel) {
      const text = cleanText(wrappedLabel);
      if (text) return text;
    }
    const ariaLabel = String(el.getAttribute('aria-label') || '').trim();
    if (ariaLabel) return ariaLabel;
    const labelledBy = String(el.getAttribute('aria-labelledby') || '').trim();
    if (labelledBy) {
      const parts = labelledBy.split(/\s+/).map((id) => cleanText(document.getElementById(id))).filter(Boolean);
      if (parts.length) return parts.join(' ');
    }
    let prev = el.previousElementSibling;
    if (prev && (prev.tagName === 'LABEL' || prev.tagName === 'SPAN' || prev.tagName === 'STRONG')) {
      const text = cleanText(prev);
      if (text) return text;
    }
    const parent = el.parentElement;
    if (parent) {
      const siblingLabel = parent.querySelector('label, .field-label, legend');
      if (siblingLabel && !siblingLabel.contains(el)) {
        const text = cleanText(siblingLabel);
        if (text) return text;
      }
    }
    return String(el.getAttribute('placeholder') || controlCandidateName(el) || '').trim();
  }

  function controlValue(el) {
    const tag = String(el.tagName || '').toUpperCase();
    if (tag === 'INPUT') {
      const type = String(el.type || 'text').toLowerCase();
      if (type === 'checkbox') return Boolean(el.checked);
      if (type === 'radio') return el.checked ? el.value : undefined;
    }
    return el.value;
  }

  function setStatePath(target, key, val) {
    if (!key) return;
    if (key.includes('.')) {
      const parts = key.split('.').filter(Boolean);
      let cursor = target;
      for (let i = 0; i < parts.length - 1; i += 1) {
        const seg = parts[i];
        if (!cursor[seg] || typeof cursor[seg] !== 'object' || Array.isArray(cursor[seg])) {
          cursor[seg] = {};
        }
        cursor = cursor[seg];
      }
      cursor[parts[parts.length - 1]] = val;
    } else {
      target[key] = val;
    }
  }

  function collectFormFields() {
    if (!document.body) return [];
    const fields = [];
    const seenRadioGroups = new Set();
    const els = Array.from(document.body.querySelectorAll('input, select, textarea'));
    for (const el of els) {
      const tag = String(el.tagName || '').toUpperCase();
      const type = tag === 'INPUT' ? String(el.type || 'text').toLowerCase() : tag.toLowerCase();
      if (tag === 'INPUT' && ['hidden', 'button', 'submit', 'reset', 'image'].includes(type)) continue;

      const key = controlSliceName(el) || controlCandidateName(el) || `field_${fields.length + 1}`;
      const label = resolveControlLabel(el) || key;
      const required = Boolean(el.required || el.hasAttribute('required') || el.getAttribute('aria-required') === 'true' || /\*/.test(label));

      if (tag === 'INPUT' && type === 'radio') {
        const radioKey = el.getAttribute('name') || key;
        if (seenRadioGroups.has(radioKey)) continue;
        seenRadioGroups.add(radioKey);
        const groupEls = els.filter((cand) => String(cand.tagName || '').toUpperCase() === 'INPUT'
          && String(cand.type || '').toLowerCase() === 'radio'
          && (cand.getAttribute('name') || key) === radioKey);
        const checked = groupEls.find((r) => r.checked);
        const value = checked ? String(checked.value || '') : '';
        fields.push({
          key: radioKey,
          label,
          tag: 'input',
          type: 'radio',
          required: groupEls.some((r) => Boolean(r.required || r.hasAttribute('required') || r.getAttribute('aria-required') === 'true')) || /\*/.test(label),
          disabled: groupEls.every((r) => Boolean(r.disabled)),
          value,
          filled: Boolean(checked),
        });
        continue;
      }

      const rawValue = controlValue(el);
      const value = rawValue === undefined ? '' : rawValue;
      const filled = typeof value === 'boolean' ? value : String(value ?? '').trim().length > 0;
      fields.push({
        key,
        label,
        tag: tag.toLowerCase(),
        type,
        required,
        disabled: Boolean(el.disabled),
        value,
        filled,
      });
    }
    return fields;
  }

  function serializeBodyHtml() {
    if (!document.body) return '';
    const liveControls = document.body.querySelectorAll('input, select, textarea');
    const clone = document.body.cloneNode(true);
    const cloneControls = clone.querySelectorAll('input, select, textarea');
    if (liveControls.length === cloneControls.length) {
      for (let i = 0; i < liveControls.length; i += 1) {
        const live = liveControls[i];
        const copy = cloneControls[i];
        copy.removeAttribute('data-papyrus-bound');
        const tag = String(live.tagName || '').toUpperCase();
        if (tag === 'INPUT') {
          const type = String(live.type || 'text').toLowerCase();
          if (type === 'checkbox' || type === 'radio') {
            if (live.checked) copy.setAttribute('checked', '');
            else copy.removeAttribute('checked');
          } else if (type !== 'file') {
            copy.setAttribute('value', live.value);
          }
        } else if (tag === 'TEXTAREA') {
          copy.textContent = live.value;
        } else if (tag === 'SELECT') {
          const liveOpts = live.querySelectorAll('option');
          const copyOpts = copy.querySelectorAll('option');
          if (liveOpts.length === copyOpts.length) {
            for (let j = 0; j < liveOpts.length; j += 1) {
              if (liveOpts[j].selected) copyOpts[j].setAttribute('selected', '');
              else copyOpts[j].removeAttribute('selected');
            }
          }
        }
      }
    }
    for (const s of Array.from(clone.querySelectorAll('script'))) {
      s.remove();
    }
    return clone.innerHTML;
  }

  function captureAllControlState() {
    if (!document.body) return;
    const els = document.body.querySelectorAll('input, select, textarea');
    for (const el of els) {
      const tag = String(el.tagName || '').toUpperCase();
      const type = String(el.type || 'text').toLowerCase();
      if (tag === 'INPUT' && ['hidden', 'button', 'submit', 'reset', 'image'].includes(type)) continue;
      const slice = controlSliceName(el);
      if (!slice) continue;
      const val = controlValue(el);
      if (val === undefined) continue;
      const existing = lookupStateValue(currentState, slice);
      if (isPlainObject(existing) && !isPlainObject(val)) continue;
      setStatePath(currentState, slice, val);
    }
  }

  function buildSnapshotPayload(requestId = null) {
    captureAllControlState();
    const formFields = collectFormFields();
    if (currentEditMode === 'full_edit') {
      currentFullBody = serializeBodyHtml();
    }
    return {
      type: 'papyrus-drop-snapshot',
      requestId,
      state: cloneJson(currentState),
      text: cloneJson(currentText),
      body_html: currentEditMode === 'full_edit' ? currentFullBody : '',
      form_fields: formFields,
    };
  }

  function applyControlValue(el, val) {
    if (val === undefined) return false;
    const tag = String(el.tagName || '').toUpperCase();
    if (tag === 'INPUT') {
      const type = String(el.type || 'text').toLowerCase();
      if (type === 'checkbox') {
        const next = Boolean(val);
        if (el.checked === next) return false;
        el.checked = next;
        return true;
      }
      if (type === 'radio') {
        const next = String(el.value) === String(val);
        if (el.checked === next) return false;
        el.checked = next;
        return true;
      }
    }
    const str = val == null ? '' : String(val);
    if (el.value === str) return false;
    el.value = str;
    return true;
  }

  function lookupStateValue(stateObj, key) {
    if (!stateObj || typeof stateObj !== 'object' || !key) return undefined;
    if (Object.prototype.hasOwnProperty.call(stateObj, key)) return stateObj[key];
    if (key.includes('.')) {
      let cur = stateObj;
      for (const part of key.split('.')) {
        if (!cur || typeof cur !== 'object' || !Object.prototype.hasOwnProperty.call(cur, part)) {
          return undefined;
        }
        cur = cur[part];
      }
      return cur;
    }
    return undefined;
  }

  function syncControlsFromState({ dispatchEvents = false } = {}) {
    if (!document.body) return;
    const els = document.body.querySelectorAll('input, select, textarea');
    isSyncingFromParent = true;
    try {
      for (const el of els) {
        const slice = controlSliceName(el);
        if (!slice) continue;
        const val = lookupStateValue(currentState, slice);
        if (val === undefined) continue;
        const changed = applyControlValue(el, val);
        if (changed && dispatchEvents) {
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        }
      }
    } finally {
      isSyncingFromParent = false;
    }
  }

  function isEditableDropTarget(node) {
    if (!node || typeof node.closest !== 'function') return false;
    const interactive = node.closest('input, textarea, [contenteditable="true"], [data-papyrus-open][data-papyrus-anchor]');
    if (!interactive) return false;
    if (interactive.matches('input, textarea')) {
      return !interactive.disabled && !interactive.readOnly;
    }
    return !interactive.closest('[data-papyrus-locked]');
  }

  function installInteractionGuards() {
    if (guardsInstalled) return;
    guardsInstalled = true;
    document.addEventListener('submit', (event) => {
      event.preventDefault();
    }, true);
    document.addEventListener('dragover', (event) => {
      if (!isEditableDropTarget(event.target)) {
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = 'none';
      }
    }, true);
    document.addEventListener('drop', (event) => {
      if (!isEditableDropTarget(event.target)) {
        event.preventDefault();
        event.stopPropagation();
      }
    }, true);
  }

  function syncOpenTextFromMap() {
    if (!document.body || !window.PapyrusReaderView) return;
    const blocks = window.PapyrusReaderView.openTextBlocks(document.body);
    for (const block of blocks) {
      const anchor = block.getAttribute('data-papyrus-anchor');
      if (!anchor || !Object.prototype.hasOwnProperty.call(currentText, anchor)) continue;
      const desired = String(currentText[anchor] || '');
      const currentVal = String(block.innerText || block.textContent || '').replace(/\r/g, '').replace(/\n$/, '');
      if (currentVal !== desired) {
        block.textContent = desired;
        if (desired === '') block.setAttribute('data-papyrus-empty', '');
        else block.removeAttribute('data-papyrus-empty');
      }
    }
  }

  function bindOpenFormControls() {
    if (!document.body) return;
    const ReaderView = window.PapyrusReaderView;
    const declared = ReaderView ? ReaderView.slicesDeclared(document.body) : false;
    const els = document.body.querySelectorAll('input, select, textarea');
    for (const el of els) {
      if (!CONTROLS.has(String(el.tagName || '').toUpperCase())) continue;
      if (String(el.type || '').toLowerCase() === 'hidden') continue;
      const access = ReaderView ? ReaderView.access(el, declared) : 'open';
      if (currentEditMode === 'fill_open_parts' && access === 'locked') {
        el.disabled = true;
        el.setAttribute('disabled', '');
        continue;
      }
      let slice = controlSliceName(el);
      if (!slice && (currentEditMode === 'full_edit' || currentOpenPolicy.default_all_slices)) {
        autoFieldCounter += 1;
        slice = `field_${autoFieldCounter}`;
        el.setAttribute('data-papyrus-auto-field', slice);
      }
      if (currentEditMode === 'fill_open_parts' && (!slice || !sliceAllowed(slice))) {
        el.disabled = true;
        el.setAttribute('disabled', '');
        continue;
      }
      if (el.dataset.papyrusBound === '1') continue;
      el.dataset.papyrusBound = '1';
      const onUpdate = () => {
        if (isSyncingFromParent || !slice) return;
        const val = controlValue(el);
        if (val === undefined) return;
        const existing = lookupStateValue(currentState, slice);
        if (isPlainObject(existing) && !isPlainObject(val)) return;
        setStatePath(currentState, slice, val);
        notifyStateListeners();
        const formFields = collectFormFields();
        const payload = {
          type: 'papyrus-drop-state',
          state: cloneJson(currentState),
          form_fields: formFields,
        };
        if (currentEditMode === 'full_edit') {
          currentFullBody = serializeBodyHtml();
          payload.body_html = currentFullBody;
        }
        postToParent(payload);
      };
      el.addEventListener('input', onUpdate);
      el.addEventListener('change', onUpdate);
    }
  }

  function finishBodySetup() {
    installInteractionGuards();
    for (const banner of Array.from(document.body.querySelectorAll('[data-papyrus-share-banner],[data-papyrus-noscript]'))) {
      banner.remove();
    }
    if (currentEditMode === 'fill_open_parts' && window.PapyrusReaderView) {
      recipientBinding = window.PapyrusReaderView.installRecipient(document, {
        text: currentText,
        placeholder: currentPlaceholder || 'Type here…',
        quietMs: 80,
        post(payload) {
          if (payload?.type === 'papyrus-recipient-text' && payload.anchor) {
            if (payload.text == null) delete currentText[payload.anchor];
            else currentText[payload.anchor] = payload.text;
            postToParent({ type: 'papyrus-recipient-text', anchor: payload.anchor, text: payload.text });
          }
        },
      });
    }
    bindOpenFormControls();
    syncControlsFromState({ dispatchEvents: true });
    if (currentEditMode === 'full_edit') {
      currentFullBody = serializeBodyHtml();
    }
    postToParent({ type: 'papyrus-drop-frame-ready' });
    postToParent(buildSnapshotPayload(null));
  }

  function renderDocument(msg) {
    autoFieldCounter = 0;
    currentEditMode = msg.editMode === 'full_edit' ? 'full_edit' : 'fill_open_parts';
    currentOpenPolicy = msg.openPolicy || { default_all_slices: false, slices: [], text_anchors: [] };
    currentText = cloneJson(msg.text || {});
    currentPlaceholder = msg.placeholder || 'Type here…';

    const parser = new DOMParser();
    const parsed = parser.parseFromString(String(msg.html || ''), 'text/html');

    let initialEmbeddedState = {};
    const stateScript = parsed.querySelector('script[data-papyrus-state]');
    if (stateScript) {
      try {
        const rawState = JSON.parse(stateScript.textContent || '{}');
        if (rawState && typeof rawState === 'object' && !Array.isArray(rawState)) {
          initialEmbeddedState = rawState;
        }
      } catch (_) {}
    }
    currentState = { ...cloneJson(initialEmbeddedState), ...cloneJson(msg.state || {}) };

    // Legacy drop-frame.html render path strips scripts because drop-frame.html is same-origin.
    for (const node of Array.from(document.head.querySelectorAll('[data-papyrus-doc-head]'))) {
      node.remove();
    }
    for (const node of Array.from(parsed.head?.children || [])) {
      const tag = String(node.tagName || '').toUpperCase();
      if (tag === 'STYLE' || (tag === 'META' && String(node.getAttribute('http-equiv') || '').toLowerCase() !== 'content-security-policy')) {
        const clone = document.importNode(node, true);
        clone.setAttribute('data-papyrus-doc-head', '');
        document.head.appendChild(clone);
      }
    }

    document.body.innerHTML = parsed.body ? parsed.body.innerHTML : String(msg.html || '');
    for (const badScript of Array.from(document.body.querySelectorAll('script'))) {
      badScript.remove();
    }

    installPapyrusApi();
    finishBodySetup();
  }

  window.addEventListener('message', (event) => {
    if (event.source !== window.parent || !event.data || typeof event.data !== 'object') return;
    if (event.data.type === 'papyrus-drop-render') {
      renderDocument(event.data);
    } else if (event.data.type === 'papyrus-drop-request-snapshot') {
      postToParent(buildSnapshotPayload(event.data.requestId || null));
    } else if (event.data.type === 'papyrus-drop-sync-entries') {
      if (event.data.state && typeof event.data.state === 'object') {
        currentState = cloneJson(event.data.state);
        syncControlsFromState({ dispatchEvents: true });
      }
      if (event.data.text && typeof event.data.text === 'object') {
        currentText = cloneJson(event.data.text);
        syncOpenTextFromMap();
      }
      if (currentEditMode === 'full_edit') {
        currentFullBody = serializeBodyHtml();
      }
    }
  });

  const configEl = document.getElementById('papyrus-drop-frame-config');
  if (configEl) {
    let cfg = {};
    try {
      cfg = JSON.parse(configEl.textContent || '{}') || {};
    } catch (_) {
      cfg = {};
    }
    if (typeof cfg.parentOrigin === 'string' && /^https?:\/\//i.test(cfg.parentOrigin)) {
      try {
        parentTargetOrigin = new URL(cfg.parentOrigin).origin;
      } catch (_) {
        parentTargetOrigin = '*';
      }
    }
    currentEditMode = cfg.editMode === 'full_edit' ? 'full_edit' : 'fill_open_parts';
    currentOpenPolicy = cfg.openPolicy || { default_all_slices: false, slices: [], text_anchors: [] };
    currentState = cloneJson(cfg.state || {});
    currentText = cloneJson(cfg.text || {});
    currentPlaceholder = cfg.placeholder || 'Type here…';
    installPapyrusApi();

    const boot = () => {
      if (!document.body) return;
      finishBodySetup();
      let resyncedAfterScripts = false;
      const resyncControlsAfterScripts = (fromScriptsReady = false) => {
        if (!document.body || resyncedAfterScripts) return;
        if (fromScriptsReady) resyncedAfterScripts = true;
        // If embedded form scripts loaded via canvas-script-runner after DOMContentLoaded and only
        // update UI counters on input/change events, dispatch an initial sync signal once scripts finish.
        isSyncingFromParent = true;
        try {
          for (const el of Array.from(document.body.querySelectorAll('input, select, textarea'))) {
            const slice = controlSliceName(el);
            if (!slice) continue;
            const val = lookupStateValue(currentState, slice);
            if (val === undefined) continue;
            applyControlValue(el, val);
            const hasVal = typeof val === 'boolean' ? val : String(val ?? '').trim().length > 0;
            if (hasVal) {
              el.dispatchEvent(new Event('input', { bubbles: true }));
              el.dispatchEvent(new Event('change', { bubbles: true }));
            }
          }
        } finally {
          isSyncingFromParent = false;
        }
        postToParent(buildSnapshotPayload(null));
      };
      window.addEventListener('papyrus:scripts-ready', () => resyncControlsAfterScripts(true), { once: true });
      window.addEventListener('load', () => resyncControlsAfterScripts(false), { once: true });
    };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', boot, { once: true });
    } else {
      boot();
    }
  } else {
    postToParent({ type: 'papyrus-drop-frame-ready' });
  }
})();
