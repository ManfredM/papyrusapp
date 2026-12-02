// GENERATED from design-system/list-interactions.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Canonical framework-free List interaction controller (DET-PAP-202).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusListInteractions = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function listInteractionState({ direction = 'ltr', slop = 8, drag = 'handle' } = {}) {
    if (!['ltr', 'rtl'].includes(direction)) throw new TypeError('direction must be ltr or rtl');
    if (!['handle', 'move'].includes(drag)) throw new TypeError('drag must be handle or move');
    let state = { mode: 'idle' };
    const copy = () => ({ ...state });
    return {
      start({ x, y, itemId, index, handle = false }) {
        state = { mode: 'pending', x, y, dx: 0, dy: 0, itemId: String(itemId ?? ''), fromIndex: index, toIndex: index, handle: Boolean(handle), targetId: null };
        return { mode: state.mode };
      },
      move({ x, y }) {
        if (!['pending', 'swipe', 'drag'].includes(state.mode)) return copy();
        state.dx = x - state.x; state.dy = y - state.y;
        if (state.mode === 'pending') {
          if (Math.max(Math.abs(state.dx), Math.abs(state.dy)) < slop) return copy();
          if (state.handle) state.mode = 'drag';
          else if (Math.abs(state.dx) > Math.abs(state.dy)) state.mode = 'swipe';
          else if (drag === 'move') state.mode = 'drag';
          else state.mode = 'cancelled';
        }
        if (state.mode === 'swipe') {
          const logical = direction === 'rtl' ? -state.dx : state.dx;
          state.side = logical >= 0 ? 'leading' : 'trailing';
          state.offset = state.dx;
        }
        return copy();
      },
      setTargetIndex(index) {
        if (state.mode === 'drag') { state.toIndex = index; state.targetId = null; }
        return copy();
      },
      setDropTarget(targetId) {
        if (state.mode === 'drag') state.targetId = String(targetId);
        return copy();
      },
      clearDropTarget() {
        if (state.mode === 'drag') state.targetId = null;
        return copy();
      },
      end() {
        const outcome = state.mode === 'drag' && state.targetId != null
          ? { mode: 'drop', itemId: state.itemId, targetId: state.targetId, fromIndex: state.fromIndex, toIndex: state.toIndex, changed: true }
          : state.mode === 'drag'
            ? { mode: 'reorder', itemId: state.itemId, fromIndex: state.fromIndex, toIndex: state.toIndex, changed: state.fromIndex !== state.toIndex }
            : state.mode === 'swipe'
              ? { mode: 'swipe', itemId: state.itemId, side: state.side, offset: state.offset, changed: false }
              : { mode: state.mode, changed: false };
        state = { mode: 'idle' };
        return outcome;
      },
      cancel() { state = { mode: 'idle' }; return copy(); },
      snapshot: copy,
    };
  }

  function swipeSettlement({ offset = 0, railWidth = 0, itemWidth = 0, actionCount = 0, actionEnabled = false, commitThreshold = 0.5 } = {}) {
    const distance = Math.abs(Number(offset) || 0);
    const rail = Math.max(0, Number(railWidth) || 0);
    const item = Math.max(0, Number(itemWidth) || 0);
    const requestedThreshold = Number(commitThreshold);
    const threshold = Number.isFinite(requestedThreshold)
      ? Math.max(0, Math.min(1, requestedThreshold))
      : 0.5;
    if (!rail || !item) return { mode: 'reset' };
    if (distance > item * threshold && actionCount === 1 && actionEnabled) return { mode: 'commit' };
    return { mode: 'reveal' };
  }

  function create(root, options = {}) {
    if (!root || !root.classList || !root.classList.contains('list')) throw new TypeError('Signal List root is required');
    const doc = root.ownerDocument;
    const computedDirection = doc.defaultView && doc.defaultView.getComputedStyle ? doc.defaultView.getComputedStyle(root).direction : 'ltr';
    const direction = options.direction || (computedDirection === 'rtl' ? 'rtl' : 'ltr');
    const machine = listInteractionState({ direction, slop: options.slop || 8, drag: options.drag || 'handle' });
    const allowReorder = options.reorder !== false;
    const targets = new Map();
    let active = null;
    let revealed = null;
    let originalOrder = [];
    let activeDropTarget = null;
    let activeDragRect = null;
    let activeSurface = null;
    let previewSurface = null;
    let destroyed = false;
    const clickGuards = new Map();
    const clearClickGuards = () => {
      clickGuards.forEach((block, item) => item.removeEventListener('click', block, true));
      clickGuards.clear();
    };

    const items = () => Array.from(root.children).filter(item => item.classList.contains('list-item'));
    const railActions = rail => rail ? Array.from(rail.querySelectorAll('button')) : [];
    const actionEnabled = action => Boolean(action && !action.disabled && action.getAttribute('aria-disabled') !== 'true');
    const actionWidth = actions => actions.reduce((width, action) => width + action.getBoundingClientRect().width, 0);
    const commitThreshold = () => {
      const requested = Number(options.commitThreshold ?? 0.5);
      return Number.isFinite(requested) ? Math.max(0, Math.min(1, requested)) : 0.5;
    };
    const itemSurface = item => {
      if (activeSurface && item === active) return activeSurface;
      return item ? item.querySelector('[data-list-item-surface]') : null;
    };
    const previewHost = item => (item.closest && item.closest('.librarybar')) || doc.body;
    const startPreview = (item, surface) => {
      if (previewSurface) return previewSurface;
      if (!surface || typeof surface.cloneNode !== 'function') return surface;
      const preview = surface.cloneNode(true);
      preview.setAttribute('data-list-drag-preview', '');
      preview.style.setProperty('left', `${activeDragRect.left}px`);
      preview.style.setProperty('top', `${activeDragRect.top}px`);
      preview.style.setProperty('width', `${activeDragRect.width}px`);
      preview.style.setProperty('height', `${activeDragRect.height}px`);
      const host = previewHost(item);
      if (host) host.appendChild(preview);
      previewSurface = preview;
      surface.style.setProperty('visibility', 'hidden');
      return preview;
    };
    const clearPreview = () => {
      if (previewSurface && previewSurface.remove) previewSurface.remove();
      previewSurface = null;
    };
    const resetItem = item => {
      if (!item) return;
      if (item === active) clearPreview();
      const surface = itemSurface(item);
      if (surface) {
        ['transform', 'left', 'top', 'width', 'height', 'visibility'].forEach(property => surface.style.removeProperty(property));
        surface.removeAttribute('data-list-drag-preview');
      }
      item.style.removeProperty('block-size');
      delete item.dataset.listInteraction;
      delete item.dataset.listSwipeReady;
    };
    const restoreOrder = () => {
      if (!originalOrder.length) return;
      originalOrder.forEach(item => { if (item.parentNode === root) root.appendChild(item); });
    };
    const clearDropStates = () => {
      targets.forEach(record => { delete record.element.dataset.listDropState; });
      activeDropTarget = null;
    };
    const clearDragVisuals = () => {
      resetItem(active);
      delete root.dataset.listInteraction;
      clearDropStates();
      activeSurface = null;
    };
    const cancelActive = () => {
      if (active && machine.snapshot().mode === 'drag') restoreOrder();
      clearDragVisuals();
      active = null;
      originalOrder = [];
      activeDragRect = null;
      machine.cancel();
    };
    const reset = () => {
      cancelActive();
      if (revealed) resetItem(revealed);
      revealed = null;
    };

    const targetAvailable = record => {
      const element = record.element;
      if (!element || element === active || element.disabled || element.hidden) return false;
      if (element.isConnected === false || element.getAttribute('aria-disabled') === 'true') return false;
      return true;
    };
    const targetAccepted = record => {
      if (!targetAvailable(record)) return false;
      if (!options.canDrop) return true;
      try {
        return options.canDrop({ itemId: active ? active.dataset.listItemId : '', targetId: record.id, source: active, target: record.element }) !== false;
      } catch (_) { return false; }
    };
    const paintEligibleTargets = () => {
      targets.forEach(record => {
        if (targetAccepted(record)) record.element.dataset.listDropState = record === activeDropTarget ? 'active' : 'eligible';
        else delete record.element.dataset.listDropState;
      });
    };
    const targetRecordFromNode = start => {
      let node = start;
      while (node) {
        if (targets.has(node)) return targets.get(node);
        node = node.parentElement || node.parentNode;
      }
      return null;
    };
    const targetRecordAt = event => {
      const stack = doc.elementsFromPoint
        ? doc.elementsFromPoint(event.clientX, event.clientY)
        : doc.elementFromPoint ? [doc.elementFromPoint(event.clientX, event.clientY)] : [];
      for (const element of stack) {
        const record = targetRecordFromNode(element);
        if (record && record.element !== active) return record;
      }
      for (const record of Array.from(targets.values()).reverse()) {
        if (record.element === active) continue;
        const bounds = record.element.getBoundingClientRect();
        if (event.clientX >= bounds.left && event.clientX <= bounds.right
          && event.clientY >= bounds.top && event.clientY <= bounds.bottom) return record;
      }
      return null;
    };

    function registerDropTarget(element, { id } = {}) {
      if (destroyed) throw new TypeError('List interaction controller is destroyed');
      if (!element || element.ownerDocument !== doc || !element.dataset) throw new TypeError('drop target must be an element in the List document');
      const targetId = String(id ?? element.getAttribute('data-list-drop-id') ?? '').trim();
      if (!targetId) throw new TypeError('drop target id is required');
      const prior = targets.get(element);
      if (prior) prior.unregister();
      const previousMarker = element.getAttribute('data-list-drop-target');
      const previousId = element.getAttribute('data-list-drop-id');
      element.setAttribute('data-list-drop-target', '');
      element.setAttribute('data-list-drop-id', targetId);
      const record = { element, id: targetId, unregister: null };
      const unregister = () => {
        if (targets.get(element) !== record) return;
        targets.delete(element);
        if (activeDropTarget === record) { activeDropTarget = null; machine.clearDropTarget(); }
        delete element.dataset.listDropState;
        if (previousMarker == null) element.removeAttribute('data-list-drop-target');
        else element.setAttribute('data-list-drop-target', previousMarker);
        if (previousId == null) element.removeAttribute('data-list-drop-id');
        else element.setAttribute('data-list-drop-id', previousId);
      };
      record.unregister = unregister;
      targets.set(element, record);
      return unregister;
    }

    items().forEach(item => {
      const id = item.getAttribute('data-list-drop-id');
      if (id != null) registerDropTarget(item, { id });
    });

    const onPointerDown = event => {
      const item = event.target.closest && event.target.closest('.list-item');
      if (!item || !root.contains(item)) return;
      if (revealed && revealed !== item) { resetItem(revealed); revealed = null; }
      const handle = event.target.closest('[data-list-reorder-handle]');
      const createIcon = event.target.closest('.folder-create');
      if (!handle && !createIcon && event.target.closest('input, textarea, select, [contenteditable="true"], .inline-name-edit, .list-item__rail button, .icon-btn, .dialog-actions')) return;
      // REQ-PAP-186 / DET-PAP-202: even a row without an action rail must
      // distinguish swipe release from a deliberate activation click.
      active = item;
      originalOrder = items();
      const surface = item.querySelector('[data-list-item-surface]');
      activeSurface = surface;
      activeDragRect = surface && surface.getBoundingClientRect ? surface.getBoundingClientRect() : { left: 0, top: 0, width: 0, height: 0 };
      machine.start({ x: event.clientX, y: event.clientY, itemId: item.dataset.listItemId, index: originalOrder.indexOf(item), handle: Boolean(handle) });
      if (handle && event.pointerId != null && item.setPointerCapture) item.setPointerCapture(event.pointerId);
    };

    const onPointerMove = event => {
      if (!active) return;
      const next = machine.move({ x: event.clientX, y: event.clientY });
      if (next.mode === 'cancelled') { resetItem(active); return; }
      if (next.mode === 'swipe') {
        const rail = active.querySelector(`[data-list-action-rail="${next.side}"]`);
        if (rail && rail.hidden && rail.childElementCount) rail.hidden = false;
        if (!rail || rail.hidden) { resetItem(active); return; }
        // Half of the row as it was when the gesture began. Revealing a
        // hidden rail must not shrink that distance and commit a partial swipe.
        const itemWidth = (activeDragRect && activeDragRect.width) || active.getBoundingClientRect().width;
        const offset = Math.max(-itemWidth, Math.min(itemWidth, next.offset));
        const actions = railActions(rail);
        const action = actions.length === 1 ? actions[0] : null;
        active.dataset.listInteraction = `swipe-${next.side}`;
        if (Math.abs(offset) > itemWidth * commitThreshold() && actionEnabled(action)) active.dataset.listSwipeReady = next.side;
        else delete active.dataset.listSwipeReady;
        itemSurface(active).style.transform = `translateX(${offset}px) translateY(0)`;
        if (active.setPointerCapture) active.setPointerCapture(event.pointerId);
        return;
      }
      if (next.mode !== 'drag') return;

      if (active.dataset.listInteraction !== 'drag') {
        active.style.setProperty('block-size', `${activeDragRect.height}px`);
        startPreview(active, itemSurface(active));
      }
      active.dataset.listInteraction = 'drag';
      root.dataset.listInteraction = 'drag';
      const painted = previewSurface || itemSurface(active);
      painted.style.transform = `translateX(${next.dx}px) translateY(${next.dy}px)`;
      const pointedRecord = targetRecordAt(event);
      activeDropTarget = pointedRecord && targetAccepted(pointedRecord) ? pointedRecord : null;
      if (activeDropTarget) {
        machine.setDropTarget(activeDropTarget.id);
      } else {
        machine.clearDropTarget();
        if (allowReorder && !pointedRecord) {
          const siblings = items().filter(item => item !== active);
          const target = siblings.find(item => event.clientY < item.getBoundingClientRect().top + item.getBoundingClientRect().height / 2);
          machine.setTargetIndex(target ? siblings.indexOf(target) : siblings.length);
        }
      }
      paintEligibleTargets();
      if (active.setPointerCapture) active.setPointerCapture(event.pointerId);
    };

    const suppressNextClick = item => {
      if (clickGuards.has(item)) return;
      const block = event => {
        // Keyboard activation and the committed action's programmatic click
        // do not belong to the pointer gesture.
        if (event.detail === 0) return;
        event.preventDefault();
        event.stopPropagation();
        item.removeEventListener('click', block, true);
        clickGuards.delete(item);
      };
      clickGuards.set(item, block);
      item.addEventListener('click', block, true);
    };

    const onPointerFinish = event => {
      if (!active) return;
      const item = active;
      const dropRecord = activeDropTarget;
      const outcome = machine.end();
      if (outcome.mode === 'swipe') {
        // Reset, reveal and commit all finish a swipe, never a row click.
        suppressNextClick(item);
        const rail = item.querySelector(`[data-list-action-rail="${outcome.side}"]`);
        const actions = railActions(rail && !rail.hidden ? rail : null);
        const width = actionWidth(actions);
        const itemWidth = item.getBoundingClientRect().width;
        const action = actions.length === 1 ? actions[0] : null;
        const settlement = swipeSettlement({
          offset: outcome.offset,
          railWidth: width,
          itemWidth,
          actionCount: actions.length,
          actionEnabled: actionEnabled(action),
          commitThreshold: commitThreshold(),
        });
        delete item.dataset.listSwipeReady;
        if (settlement.mode === 'commit') {
          resetItem(item);
          revealed = null;
          action.click();
        } else if (settlement.mode === 'reveal') {
          const sign = outcome.offset < 0 ? -1 : 1;
          itemSurface(item).style.transform = `translateX(${sign * width}px) translateY(0)`;
          item.dataset.listInteraction = `revealed-${outcome.side}`;
          revealed = item;
        } else resetItem(item);
      } else if (outcome.mode === 'drop') {
        const accepted = dropRecord && targets.get(dropRecord.element) === dropRecord && targetAccepted(dropRecord);
        restoreOrder();
        clearDragVisuals();
        suppressNextClick(item);
        if (dropRecord && dropRecord.element) suppressNextClick(dropRecord.element);
        if (accepted && options.onDrop) options.onDrop({ ...outcome, source: item, target: dropRecord.element });
      } else if (allowReorder && outcome.mode === 'reorder') {
        clearDragVisuals();
        suppressNextClick(item);
        if (outcome.changed) {
          const siblings = originalOrder.filter(row => row !== item && row.parentNode === root);
          const target = siblings[outcome.toIndex] || null;
          root.insertBefore(item, target);
          if (options.onReorder) options.onReorder({ ...outcome, order: items().map(row => row.dataset.listItemId) });
        }
      } else {
        if (outcome.mode === 'reorder' || outcome.mode === 'drag') restoreOrder();
        clearDragVisuals();
      }
      active = null;
      activeDropTarget = null;
      originalOrder = [];
      activeDragRect = null;
      if (event && item.releasePointerCapture && item.hasPointerCapture && item.hasPointerCapture(event.pointerId)) item.releasePointerCapture(event.pointerId);
    };

    const onPointerCancel = () => cancelActive();
    const onKeyDown = event => { if (event.key === 'Escape') reset(); };
    const onClick = event => {
      const action = event.target.closest && event.target.closest('.list-item__rail button');
      if (action) queueMicrotask(reset);
      else if (revealed && event.target.closest('[data-list-item-surface]')) {
        event.preventDefault(); event.stopPropagation(); reset();
      }
    };

    // Some browsers omit the post-gesture click. Never consume a new press.
    doc.addEventListener('pointerdown', clearClickGuards, true);
    root.addEventListener('pointerdown', onPointerDown);
    doc.addEventListener('pointermove', onPointerMove);
    // A long-press rename consumes pointerup at the label. Finish tracking
    // before that handler, so its later Save click cannot finish a stale swipe.
    doc.addEventListener('pointerup', onPointerFinish, true);
    doc.addEventListener('pointercancel', onPointerCancel, true);
    root.addEventListener('keydown', onKeyDown);
    root.addEventListener('click', onClick);

    return Object.freeze({
      root,
      state: machine,
      reset,
      registerDropTarget,
      destroy() {
        if (destroyed) return;
        reset();
        clearClickGuards();
        doc.removeEventListener('pointerdown', clearClickGuards, true);
        destroyed = true;
        root.removeEventListener('pointerdown', onPointerDown);
        doc.removeEventListener('pointermove', onPointerMove);
        doc.removeEventListener('pointerup', onPointerFinish, true);
        doc.removeEventListener('pointercancel', onPointerCancel, true);
        root.removeEventListener('keydown', onKeyDown);
        root.removeEventListener('click', onClick);
        Array.from(targets.values()).forEach(record => record.unregister());
      },
    });
  }

  return Object.freeze({ listInteractionState, swipeSettlement, create });
});
