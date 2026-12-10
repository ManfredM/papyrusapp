// GENERATED from design-system/inline-name-edit.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Shared inline-name controller (DET-PAP-169). Domain surfaces provide only
// identity-addressed persistence; this module owns one retryable UI lifecycle.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusInlineNameEdit = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  // CONFORMANCE: REQ-PAP-189 / UT-PAP-217
  // The attempted value survives every refusal. Only success, unchanged input,
  // or explicit cancellation reaches a terminal state; blur is inert.
  function inlineNameEditState(originalValue, { maxLength = 255, validate = null, commitUnchanged = false } = {}) {
    const original = String(originalValue ?? '').trim();
    let phase = 'editing';
    let attempted = String(originalValue ?? '');
    let error = '';
    return {
      submit(rawValue) {
        if (phase !== 'editing') return { accepted: false, reason: 'inactive' };
        attempted = String(rawValue ?? '');
        const value = attempted.trim();
        error = '';
        if (!value) return { accepted: false, reason: 'empty' };
        if (value.length > maxLength) return { accepted: false, reason: 'too_long' };
        const refusal = validate ? validate(value) : null;
        if (refusal) return { accepted: false, reason: refusal };
        // Issue #1755: the name of something not yet created is committed
        // even when the suggested name was left as it is.
        if (value === original && !commitUnchanged) {
          phase = 'unchanged';
          return { accepted: false, reason: 'unchanged', terminal: true, value };
        }
        phase = 'pending';
        return { accepted: true, value };
      },
      fail(message) {
        if (phase !== 'pending') return false;
        phase = 'editing'; error = String(message || ''); return true;
      },
      succeed() {
        if (phase !== 'pending') return false;
        phase = 'saved'; error = ''; return true;
      },
      cancel() {
        if (phase !== 'editing') return false;
        phase = 'cancelled'; error = ''; return true;
      },
      blur() { return false; },
      phase() { return phase; },
      value() { return attempted; },
      error() { return error; },
    };
  }

  const STACKED_INLINE_THRESHOLD = 240;
  let activeEditor = null;

  function createInlineNameEdit(options) {
    const doc = options.document || document;
    const view = doc.defaultView || root;
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    const editorMounted = (node) => {
      let current = node;
      while (current) {
        if (current.nodeType === 9) return true;
        current = current.parentNode;
      }
      return false;
    };
    if (activeEditor && editorMounted(activeEditor.root)) {
      activeEditor.input.focus(); activeEditor.input.select();
      return null;
    }
    activeEditor = null;
    const state = inlineNameEditState(options.value, {
      maxLength: options.maxLength,
      validate: options.validate,
      commitUnchanged: Boolean(options.commitUnchanged),
    });
    const typography = options.typography === 'lead' ? 'lead' : 'body';
    const editorRoot = Signal.node('div', {
      document: doc,
      className: ['inline-name-edit', `inline-name-edit--${typography}`],
      attributes: { 'data-inline-name-edit': options.kind || 'name' },
    });
    const input = Signal.field({
      document: doc,
      tagName: 'textarea',
      rows: 1,
      className: ['inline-name-edit__field', `inline-name-edit__field--${typography}`],
      value: String(options.value ?? ''),
      maxLength: options.maxLength || 255,
      autocomplete: 'off',
      label: options.label,
    });
    const actions = Signal.node('span', { document: doc, className: 'inline-name-edit__actions' });
    const save = Signal.iconButton({ document: doc, symbol: 'check', label: options.saveLabel, attributes: { title: options.saveLabel } });
    const cancel = Signal.iconButton({ document: doc, symbol: 'close', label: options.cancelLabel, attributes: { title: options.cancelLabel } });
    actions.append(save, cancel);
    const error = Signal.node('span', { document: doc, className: 'inline-name-edit__error', attributes: { role: 'alert' } });
    editorRoot.append(input, actions, error);

    const cssApi = (view && view.CSS) || root.CSS;
    const getStyle = (view && typeof view.getComputedStyle === 'function')
      ? view.getComputedStyle.bind(view)
      : (typeof root.getComputedStyle === 'function' ? root.getComputedStyle.bind(root) : null);
    const ResizeObserverCtor = (view && view.ResizeObserver) || root.ResizeObserver;
    const raf = (view && typeof view.requestAnimationFrame === 'function')
      ? view.requestAnimationFrame.bind(view)
      : (typeof root.requestAnimationFrame === 'function' ? root.requestAnimationFrame.bind(root) : null);

    const syncLayout = () => {
      const rect = typeof editorRoot.getBoundingClientRect === 'function' ? editorRoot.getBoundingClientRect() : null;
      const width = Number(editorRoot.clientWidth || (rect && rect.width) || 0);
      if (width > 0 && width < STACKED_INLINE_THRESHOLD) {
        editorRoot.dataset.layout = 'stacked';
      } else {
        delete editorRoot.dataset.layout;
      }
    };
    const supportsFieldSizing = () => Boolean(cssApi && typeof cssApi.supports === 'function' && cssApi.supports('field-sizing', 'content'));
    const syncHeight = () => {
      if (supportsFieldSizing()) {
        if (input.style && input.style.height) input.style.height = '';
        return;
      }
      if (!input.style) return;
      input.style.height = 'auto';
      const scrollHeight = Number(input.scrollHeight || 0);
      if (scrollHeight > 0) {
        let borderBlock = 0;
        if (getStyle) {
          try {
            const computed = getStyle(input);
            borderBlock = (Number.parseFloat(computed && computed.borderTopWidth) || 0)
              + (Number.parseFloat(computed && computed.borderBottomWidth) || 0);
          } catch (_error) {
            borderBlock = 0;
          }
        }
        input.style.height = `${scrollHeight + borderBlock}px`;
      }
    };

    let finished = false, busyTimer = null, progress = null, resizeObserver = null;
    if (typeof ResizeObserverCtor === 'function') {
      resizeObserver = new ResizeObserverCtor(() => {
        if (finished) return;
        syncLayout();
        syncHeight();
      });
      if (typeof resizeObserver.observe === 'function') resizeObserver.observe(editorRoot);
    }
    const setBusy = busy => {
      if (busyTimer != null) { clearTimeout(busyTimer); busyTimer = null; }
      if (progress) { progress.remove(); progress = null; }
      if (busy) busyTimer = setTimeout(() => {
        busyTimer = null;
        if (finished || state.phase() !== 'pending' || !editorMounted(editorRoot)) return;
        progress = Signal.progress({ document: doc, label: options.busyLabel || 'Saving changes…', className: 'inline-name-edit__progress' });
        editorRoot.append(progress);
      }, 1000);
      editorRoot.setAttribute('aria-busy', String(busy));
      input.disabled = busy; save.disabled = busy; cancel.disabled = busy;
    };
    const showError = message => {
      error.textContent = String(message || options.invalidError || '');
      editorRoot.dataset.state = 'error'; input.setAttribute('aria-invalid', 'true');
      input.focus(); input.select();
    };
    const clearError = () => {
      error.textContent = ''; delete editorRoot.dataset.state; input.removeAttribute('aria-invalid');
    };
    const finish = (reason, payload) => {
      if (finished) return;
      finished = true;
      if (resizeObserver && typeof resizeObserver.disconnect === 'function') resizeObserver.disconnect();
      resizeObserver = null;
      setBusy(false); activeEditor = null; editorRoot.remove();
      if (options.finish) options.finish(reason, payload);
    };
    const submit = async () => {
      const outcome = state.submit(input.value);
      if (outcome.terminal) { finish('unchanged'); return; }
      if (!outcome.accepted) {
        if (outcome.reason === 'inactive') return;
        const message = outcome.reason === 'empty' ? options.emptyError
          : outcome.reason === 'too_long' ? options.tooLongError
            : outcome.reason;
        showError(message); return;
      }
      clearError(); setBusy(true);
      try {
        const result = await options.commit(outcome.value);
        state.succeed(); finish('saved', result);
      } catch (failure) {
        const message = failure && failure.message ? failure.message : options.invalidError;
        state.fail(message); setBusy(false); showError(message);
      }
    };
    const cancelEdit = () => {
      if (!state.cancel()) return;
      finish('cancelled');
    };
    input.addEventListener('input', () => {
      const raw = String(input.value ?? '');
      if (/[\r\n]/.test(raw)) {
        const start = typeof input.selectionStart === 'number' ? input.selectionStart : raw.length;
        const end = typeof input.selectionEnd === 'number' ? input.selectionEnd : start;
        const sanitized = raw.replace(/\r?\n+/g, ' ');
        const nextStart = raw.slice(0, start).replace(/\r?\n+/g, ' ').length;
        const nextEnd = raw.slice(0, end).replace(/\r?\n+/g, ' ').length;
        input.value = sanitized;
        if (typeof input.setSelectionRange === 'function') {
          input.setSelectionRange(nextStart, nextEnd);
        }
      }
      syncHeight();
    });
    input.addEventListener('keydown', event => {
      if (event.key === 'Enter') {
        event.preventDefault();
        event.stopPropagation();
        if (event.isComposing || event.keyCode === 229) return;
        submit();
      } else if (event.key === 'Escape') {
        event.preventDefault(); event.stopPropagation(); cancelEdit();
      }
    });
    input.addEventListener('blur', () => state.blur());
    save.addEventListener('click', submit); cancel.addEventListener('click', cancelEdit);

    const controller = { root: editorRoot, input, save, cancel, submit, cancelEdit, state };
    activeEditor = controller;
    const syncOnMount = () => {
      if (finished) return;
      syncLayout();
      syncHeight();
      input.focus();
      input.select();
    };
    queueMicrotask(() => {
      syncOnMount();
      if (raf) raf(() => {
        if (finished) return;
        syncLayout();
        syncHeight();
      });
    });
    return controller;
  }

  return { inlineNameEditState, createInlineNameEdit };
});
