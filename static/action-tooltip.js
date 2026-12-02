// GENERATED from design-system/action-tooltip.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else {
    root.PapyrusActionTooltip = api;
    if (root.document) api.mount(root.document);
  }
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  const ACTION_SELECTOR = '.badge__action[data-action-tooltip], .icon-btn[data-action-tooltip], .btn--toolbar[data-action-tooltip]';
  const INFO_SELECTOR = '.identity-fingerprint[data-info-tooltip], .badge[data-info-tooltip], .editable-label[data-info-tooltip], .list-tile[data-info-tooltip], .doc-row[data-info-tooltip]';
  const DEFAULT_DELAY = 350;
  const DEFAULT_INSET = 8;
  const DEFAULT_GAP = 8;

  function delayMilliseconds(value) {
    const text = String(value || '').trim();
    const match = /^([0-9]+(?:\.[0-9]+)?)(ms|s)$/.exec(text);
    if (!match) return DEFAULT_DELAY;
    const amount = Number(match[1]);
    return Math.max(0, match[2] === 's' ? amount * 1000 : amount);
  }

  function placementFor(target, tooltip, viewport, inset = DEFAULT_INSET, gap = DEFAULT_GAP) {
    const maxLeft = Math.max(inset, viewport.width - inset - tooltip.width);
    const right = Number.isFinite(target.right) ? target.right : target.left + target.width;
    const rawHit = Number(target.hitX);
    const anchorX = Number.isFinite(rawHit)
      ? Math.min(right, Math.max(target.left, rawHit))
      : target.left + target.width / 2;
    const centered = anchorX - tooltip.width / 2;
    const left = Math.min(maxLeft, Math.max(inset, centered));
    const above = target.top - gap - tooltip.height;
    const below = target.bottom + gap;
    const useBelow = above < inset && below + tooltip.height <= viewport.height - inset;
    const unclampedTop = useBelow ? below : above;
    const maxTop = Math.max(inset, viewport.height - inset - tooltip.height);
    return {
      left: Math.min(maxLeft, Math.max(inset, left)),
      top: Math.min(maxTop, Math.max(inset, unclampedTop)),
      side: useBelow ? 'below' : 'above',
    };
  }

  function actionTarget(node, pointerType, options = {}) {
    if (pointerType === 'touch' || !node || typeof node.closest !== 'function') return null;
    const target = node.closest(ACTION_SELECTOR);
    if (!target) return null;
    if (options.requireConnected !== false && target.isConnected === false) return null;
    if ((target.disabled || target.getAttribute('aria-disabled') === 'true')
        && !(target.classList?.contains('icon-btn') && String(target.getAttribute('data-disabled-tooltip') || '').trim())) return null;
    if (!String(target.getAttribute('data-action-tooltip') || '').trim()) return null;
    return target;
  }

  function infoTarget(node, pointerType, options = {}) {
    if (pointerType === 'touch' || !node || typeof node.closest !== 'function') return null;
    const target = node.closest(INFO_SELECTOR);
    if (!target) return null;
    if (options.requireConnected !== false && target.isConnected === false) return null;
    if (!String(target.getAttribute('data-info-tooltip') || '').trim()) return null;
    return target;
  }

  function tooltipTarget(node, pointerType, options) {
    const action = actionTarget(node, pointerType, options);
    if (action) return { node: action, kind: 'action', text: action.disabled || action.getAttribute('aria-disabled') === 'true' ? action.getAttribute('data-disabled-tooltip') : action.getAttribute('data-action-tooltip') };
    const info = infoTarget(node, pointerType, options);
    if (info) return { node: info, kind: 'info', text: info.getAttribute('data-info-tooltip') };
    return null;
  }

  function tooltipHost(target, doc) {
    const dialog = target && typeof target.closest === 'function'
      ? target.closest('dialog[open]') : null;
    return dialog || doc.body || doc.documentElement;
  }

  function hostPositionFor(position, hostRect, scroll = {}, border = {}) {
    return {
      left: position.left - hostRect.left + (scroll.left || 0) - (border.left || 0),
      top: position.top - hostRect.top + (scroll.top || 0) - (border.top || 0),
    };
  }

  function mount(doc, options = {}) {
    if (!doc || doc.__papyrusActionTooltip) return doc && doc.__papyrusActionTooltip;
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    const win = doc.defaultView;
    const tooltip = Signal.tooltip({
      document: doc,
      id: 'papyrus-tooltip',
    });
    const documentHost = doc.body || doc.documentElement;
    documentHost.appendChild(tooltip);

    let timer = null;
    let shownTarget = null;
    let pointerTarget = null;
    let focusTarget = null;
    let generation = 0, touchFocus = false;

    function clearTimer() {
      if (timer !== null) win.clearTimeout(timer);
      timer = null;
    }

    function hide() {
      generation += 1;
      clearTimer();
      Signal.tooltip.configure(tooltip, { text: '', hidden: true, side: null });
      tooltip.style.position = 'fixed';
      if (tooltip.parentNode !== documentHost) documentHost.appendChild(tooltip);
      shownTarget = null;
    }

    function dismiss() {
      pointerTarget = null;
      focusTarget = null;
      hide();
    }

    function show(candidate) {
      timer = null;
      const current = candidate && tooltipTarget(candidate.node);
      if (!current || !candidate.node.isConnected || current.node !== candidate.node
          || current.kind !== candidate.kind) return hide();
      const target = candidate.node;
      const host = tooltipHost(target, doc);
      if (tooltip.parentNode !== host) host.appendChild(tooltip);
      tooltip.style.position = host === documentHost ? 'fixed' : 'absolute';
      Signal.tooltip.configure(tooltip, { text: current.text, hidden: false });
      tooltip.style.visibility = 'hidden';
      tooltip.style.maxWidth = Math.max(0, win.innerWidth - 2 * DEFAULT_INSET) + 'px';
      const box = target.getBoundingClientRect();
      const targetRect = {
        left: box.left,
        top: box.top,
        right: box.right,
        bottom: box.bottom,
        width: box.width,
        height: box.height,
      };
      if (Number.isFinite(candidate.hitX)) targetRect.hitX = candidate.hitX;
      const tooltipRect = tooltip.getBoundingClientRect();
      const position = placementFor(targetRect, tooltipRect, {
        width: win.innerWidth,
        height: win.innerHeight,
      });
      let renderedPosition = position;
      if (host !== documentHost) {
        const hostStyle = win.getComputedStyle(host);
        renderedPosition = hostPositionFor(
          position,
          host.getBoundingClientRect(),
          { left: host.scrollLeft, top: host.scrollTop },
          {
            left: Number.parseFloat(hostStyle.borderLeftWidth) || 0,
            top: Number.parseFloat(hostStyle.borderTopWidth) || 0,
          },
        );
      }
      tooltip.style.left = renderedPosition.left + 'px';
      tooltip.style.top = renderedPosition.top + 'px';
      Signal.tooltip.configure(tooltip, { side: position.side });
      tooltip.style.visibility = '';
      shownTarget = candidate;
    }

    function schedule(candidate) {
      if (!candidate) return hide();
      if (shownTarget && shownTarget.node === candidate.node && shownTarget.kind === candidate.kind
          && !tooltip.hidden) return;
      hide();
      const style = win.getComputedStyle(doc.documentElement);
      const delay = delayMilliseconds(style.getPropertyValue('--motion-tooltip-delay'));
      const scheduledGeneration = generation;
      timer = win.setTimeout(() => {
        if (scheduledGeneration === generation) show(candidate);
      }, delay);
    }

    function dropIfDetached(candidate) {
      if (candidate && candidate.node && candidate.node.isConnected === false) return null;
      return candidate;
    }

    function reconcile() {
      pointerTarget = dropIfDetached(pointerTarget);
      focusTarget = dropIfDetached(focusTarget);
      if (shownTarget && shownTarget.node && shownTarget.node.isConnected === false) {
        dismiss();
        return;
      }
      schedule(focusTarget || pointerTarget);
    }

    doc.addEventListener('pointerover', event => {
      const target = tooltipTarget(event.target, event.pointerType);
      if (!target || (event.relatedTarget && target.node.contains(event.relatedTarget))) return;
      focusTarget = null;
      const hitX = Number(event.clientX);
      pointerTarget = Number.isFinite(hitX) ? { ...target, hitX } : target;
      reconcile();
    });
    doc.addEventListener('pointerout', event => {
      const target = tooltipTarget(event.target, event.pointerType, { requireConnected: false });
      if (!target || (event.relatedTarget && target.node.contains(event.relatedTarget))) return;
      if (pointerTarget && pointerTarget.node === target.node) pointerTarget = null;
      // Click-focus on an informational label must not keep the overlay after
      // the pointer leaves that same trigger (REQ-PAP-210).
      if (focusTarget && focusTarget.node === target.node) focusTarget = null;
      reconcile();
    });
    doc.addEventListener('pointerdown', event => { touchFocus = event.pointerType === 'touch'; if(touchFocus && event.target.closest?.('.icon-btn[data-action-tooltip]')) dismiss(); }, true);
    doc.addEventListener('focusin', event => {
      pointerTarget = null;
      focusTarget = touchFocus && event.target.closest?.('.icon-btn[data-action-tooltip]') ? null : tooltipTarget(event.target);
      reconcile();
    });
    doc.addEventListener('focusout', event => {
      const target = tooltipTarget(event.target, undefined, { requireConnected: false });
      if (focusTarget && (!target || focusTarget.node === target.node)) focusTarget = null;
      reconcile();
    });
    doc.addEventListener('click', event => {
      const target = tooltipTarget(event.target);
      if (!target || target.kind === 'action') dismiss();
    }, true);
    doc.addEventListener('keydown', event => {
      touchFocus = false;
      if (event.key === 'Escape') dismiss();
    }, true);
    doc.addEventListener('visibilitychange', () => {
      if (doc.hidden) dismiss();
    });
    if (win && typeof win.MutationObserver === 'function') {
      const observer = new win.MutationObserver(() => {
        if ((shownTarget && shownTarget.node && shownTarget.node.isConnected === false)
            || (pointerTarget && pointerTarget.node && pointerTarget.node.isConnected === false)
            || (focusTarget && focusTarget.node && focusTarget.node.isConnected === false)) {
          reconcile();
        }
      });
      observer.observe(doc.documentElement || documentHost, { childList: true, subtree: true });
    }

    const controller = { hide, dismiss, tooltip };
    doc.__papyrusActionTooltip = controller;
    return controller;
  }

  return {
    ACTION_SELECTOR, INFO_SELECTOR, delayMilliseconds, placementFor, tooltipHost, hostPositionFor,
    actionTarget, infoTarget, tooltipTarget, mount,
  };
});
