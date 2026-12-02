// GENERATED from design-system/select-control.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Signal themed-select controller (issue #418 browser feature boundary).
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusSelect = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  // Progressive-enhancement for <select>: a native select's popup is drawn by
  // the OS and can't be themed, so we hide it and drive a Signal .cselect
  // listbox from it. The native element stays the source of truth for value;
  // choosing an option sets it and dispatches 'change' so existing handlers
  // fire unchanged. Call the returned refresh() after options or value change
  // programmatically (and after toggling .hidden / .disabled). Returns null if
  // the select is missing.
  function enhanceSelect(sel, opts = {}) {
    if (!sel) return null;
    const doc = opts.document || sel.ownerDocument || root.document;
    const Signal = opts.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    const wrap = Signal.node('div', { document: doc, className: 'cselect' });
    sel.parentNode.insertBefore(wrap, sel);
    wrap.appendChild(sel);
    sel.classList.add('cselect-native');

    const trigger = Signal.button({
      document: doc,
      baseClass: false,
      className: [
        'cselect-trigger',
        opts.underline ? 'cselect-trigger--underline' : '',
        opts.emphasis === 'regular' ? 'cselect-trigger--regular' : '',
      ].filter(Boolean),
      attributes: { 'aria-haspopup': 'listbox', 'aria-expanded': 'false' },
    });
    if (sel.title) trigger.title = sel.title;
    const valueEl = Signal.node('span', { document: doc, className: 'cselect-value' });
    trigger.appendChild(valueEl);
    trigger.appendChild(Signal.materialIcon({ document: doc, symbol: 'arrow_drop_down', size: 18, className: 'cselect-caret' }));

    const menu = Signal.node('div', {
      document: doc,
      className: [
        'cselect-menu',
        opts.align === 'right' ? 'cselect-menu--right' : '',
        opts.placement === 'up' ? 'cselect-menu--up' : '',
      ].filter(Boolean),
      attributes: { role: 'listbox' },
    });
    menu.hidden = true;

    wrap.append(trigger, menu);
    // Issue #1785 (REQ-PAP-228): the open listbox floats in the top layer
    // beside its trigger, so no dialog or scrolling area can cut it off.
    const overlay = typeof Signal.floatingOverlay === 'function'
      ? Signal.floatingOverlay(trigger, menu, { align: opts.align === 'right' ? 'end' : 'start', placement: opts.placement })
      : { show() { menu.hidden = false; }, hide() { menu.hidden = true; } };

    function close() { overlay.hide(); trigger.setAttribute('aria-expanded', 'false'); }
    // DET-PAP-071: an option may carry a secondary origin line and a supporting
    // description (dataset, so the native <option> text stays the plain label
    // the trigger and screen readers read as the value).
    function aliasesFor(o) {
      try {
        const aliases = JSON.parse(o.dataset.aliases || '[]');
        return Array.isArray(aliases) ? aliases.map(String) : [];
      } catch {
        return [];
      }
    }
    function buildOption(o, parent) {
      const selected = o.selected || aliasesFor(o).includes(String(sel.value));
      const actionable = o.dataset.actionable === 'true';
      const b = Signal.button({
        document: doc,
        baseClass: false,
        className: ['cselect-opt', selected ? 'sel' : '', actionable ? 'cselect-opt--dimmed' : ''].filter(Boolean),
        disabled: o.disabled && !actionable,
        attributes: {
          role: 'option',
          'aria-selected': selected ? 'true' : 'false',
          'aria-disabled': (o.disabled || actionable) ? 'true' : 'false',
        },
      });
      if (o.title) b.title = o.title;
      const head = Signal.node('span', { document: doc, className: 'cselect-opt-head' });
      // An option may carry a flag icon (data-flag = locale tag) — the language
      // picker uses this; other pickers set no flag and are unaffected.
      if (o.dataset.flag && typeof PapyrusFlags !== 'undefined') {
        head.insertAdjacentHTML('beforeend', PapyrusFlags.markup(o.dataset.flag));
      }
      const label = Signal.node('span', { document: doc, className: 'cselect-opt-label', text: o.textContent });
      head.appendChild(label);
      if (o.dataset.origin) {
        const origin = Signal.node('span', { document: doc, className: 'cselect-opt-origin', text: o.dataset.origin });
        head.appendChild(origin);
      }
      // The check belongs on the label line, not below the description.
      head.appendChild(Signal.materialIcon({ document: doc, symbol: 'check', size: 16, className: 'cselect-check' }));
      b.appendChild(head);
      if (o.dataset.description) {
        const description = Signal.node('small', { document: doc, className: 'cselect-opt-desc', text: o.dataset.description });
        b.appendChild(description);
      }
      b.onclick = async () => {
        if (o.disabled && !actionable) return;
        if (actionable || sel.value !== o.value) {
          close();
          if (opts.beforeChange && !(await opts.beforeChange(o.value))) {
            refresh();
            trigger.focus();
            return;
          }
          if (actionable) {
            refresh();
            close();
            trigger.focus();
            return;
          }
          sel.value = o.value;
          const EventCtor = root.Event || (typeof Event === 'function' ? Event : null);
          sel.dispatchEvent(EventCtor ? new EventCtor('change', { bubbles: true }) : { type: 'change', bubbles: true });
        }
        refresh();
        close();
        trigger.focus();
      };
      parent.appendChild(b);
    }
    // Projects <optgroup> into the themed listbox so both renderings carry the
    // same sections in the same order (REQ-PAP-102). The heading is a labelled
    // group, never a focusable row, so keyboard order still matches the native
    // control exactly.
    function build() {
      menu.replaceChildren();
      for (const node of sel.children) {
        if (node.tagName === 'OPTGROUP') {
          const group = Signal.node('div', {
            document: doc,
            className: 'cselect-group',
            attributes: { role: 'group', 'aria-label': node.label },
          });
          const heading = Signal.node('div', {
            document: doc,
            className: 'cselect-group-title',
            text: node.label,
            attributes: { 'aria-hidden': 'true' },
          });
          group.appendChild(heading);
          for (const o of node.children) if (!o.hidden) buildOption(o, group);
          menu.appendChild(group);
        } else if (node.tagName === 'OPTION' && !node.hidden) {
          buildOption(node, menu);
        }
      }
    }
    function open() {
      if (sel.disabled || !sel.options.length) return;
      build();
      overlay.show();
      trigger.setAttribute('aria-expanded', 'true');
      const cur = menu.querySelector('.cselect-opt.sel')
        || menu.querySelector('.cselect-opt:not(:disabled)');
      if (cur) cur.focus();
    }
    function refresh() {
      const selected = sel.options[sel.selectedIndex];
      // A hidden compatibility value may remain the native source of truth for
      // an existing document. Present the visible logical option that owns it,
      // just as buildOption() marks that row selected in the open menu.
      const o = selected && selected.hidden
        ? [...sel.options].find(candidate => !candidate.hidden
          && aliasesFor(candidate).includes(String(sel.value))) || selected
        : selected;
      if (o && o.dataset.flag && typeof PapyrusFlags !== 'undefined') {
        // Flag + label in the trigger; the label is inserted as text (never
        // HTML). flagOnly keeps the label for assistive tech but shows only
        // the flag (owner decision 2026-08-12, header density).
        valueEl.innerHTML = PapyrusFlags.markup(o.dataset.flag);
        const label = doc.createElement('span');
        label.textContent = o.textContent;
        if (opts.flagOnly) label.className = 'visually-hidden';
        valueEl.appendChild(label);
      } else {
        valueEl.textContent = o ? o.textContent : (opts.placeholder || '');
      }
      trigger.disabled = sel.disabled;
      wrap.hidden = sel.hidden;
    }

    trigger.onclick = () => (menu.hidden ? open() : close());
    menu.addEventListener('keydown', e => {
      const items = [...menu.querySelectorAll('.cselect-opt:not(:disabled)')];
      const i = items.indexOf(doc.activeElement);
      if (e.key === 'Escape') { e.preventDefault(); close(); trigger.focus(); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); (items[i + 1] || items[0]).focus(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); (items[i - 1] || items[items.length - 1]).focus(); }
      else if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); doc.activeElement.click(); }
    });
    doc.addEventListener('click', e => { if (!wrap.contains(e.target)) close(); });

    refresh();
    sel._cselect = { refresh };
    return sel._cselect;
  }

  return { enhanceSelect };
});
