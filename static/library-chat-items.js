// GENERATED from design-system/library-chat-items.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Papyrus Library chat items entry (REQ-PAP-356 / DET-PAP-349 / UT-PAP-1134,
// issue #1933). Renders validated document and folder items attached to a
// Library assistant turn using canonical Signal List, List item, List tile,
// Button, Icon button, Material icon and Badge components.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusLibraryChatItems = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  const ENGLISH = Object.freeze({
    'library.chatItems.defaultHeading': 'Library matches',
    'library.chatItems.showInLibrary': 'Show in library',
    'library.chatItems.revealInLibrary': 'Show in library',
    'library.chatItems.unavailable': 'Unavailable',
    'library.selection.select': 'Select for Library chat',
    'library.selection.deselect': 'Remove from selection',
    'library.selection.selected': 'Selected',
    'library.selection.selectAll': 'Select all',
    'library.selection.deselectAll': 'Clear selection',
    'library.selection.count': '{count} selected for Library chat',
    'library.selection.clear': 'Clear selection',
    'library.selection.showSelected': 'Show selected',
    'search.archived': 'Archived',
    'currentWork.received': 'Received',
  });

  function english(key, params = null) {
    let value = String(ENGLISH[key] || key);
    if (params) {
      for (const [name, replacement] of Object.entries(params)) {
        value = value.replaceAll(`{${name}}`, String(replacement));
      }
    }
    return value;
  }

  function signal(options) {
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    return Signal;
  }

  const INLINE_REF_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/;

  function lookup(table, id) {
    if (!table || !id) return null;
    if (typeof table.get === 'function') return table.get(id) || null;
    return Object.prototype.hasOwnProperty.call(table, id) ? table[id] : null;
  }

  function countTitleMatches(table, title) {
    if (!table || !title) return 0;
    const entries = typeof table.values === 'function' ? table.values() : Object.values(table);
    let count = 0;
    for (const entry of entries) {
      const entryTitle = entry ? String(entry.title || entry.name || '').trim() : '';
      if (entryTitle === title) count += 1;
    }
    return count;
  }

  // REQ-PAP-356 / DET-PAP-349 (issue #1933, Phase 2): validate an inline
  // `papyrus:doc/<id>` or `papyrus:folder/<id>` reference strictly against the
  // active identity's live workspace projection, ignoring untrusted model label
  // text and failing closed to `null` for missing/malformed/foreign IDs.
  function resolveInlineReference(ref, options = {}) {
    if (!ref || (ref.kind !== 'document' && ref.kind !== 'folder')) return null;
    const id = typeof ref.id === 'string' ? ref.id : '';
    if (!INLINE_REF_ID_RE.test(id)) return null;
    if (options.identityRef && options.activeIdentity && String(options.identityRef) !== String(options.activeIdentity)) {
      return null;
    }
    const table = ref.kind === 'folder' ? options.liveFolders : options.liveDocuments;
    const live = lookup(table, id);
    if (!live) return null;
    const title = String(live.title || live.name || '').trim();
    if (!title) return null;
    const path = live.path ? String(live.path) : null;
    const displayLabel = path && countTitleMatches(table, title) > 1 ? `${title} (${path})` : title;
    const tooltip = path ? `${path} / ${title}` : title;
    return {
      kind: ref.kind,
      id,
      title,
      path,
      displayLabel,
      tooltip,
    };
  }

  function renderInlineReference(resolved, options = {}) {
    if (!resolved) return null;
    const document = options.document || root.document;
    const Signal = signal(options);
    return Signal.button({
      document,
      variant: 'quiet',
      leadingSymbol: resolved.kind === 'folder' ? 'folder' : 'description',
      text: resolved.displayLabel,
      className: 'library-inline-ref',
      onClick: () => {
        if (resolved.kind === 'folder') options.onRevealFolder?.(resolved.id);
        else options.onOpenDocument?.(resolved.id);
      },
      attributes: {
        'data-library-inline-ref': resolved.id,
        'data-library-inline-kind': resolved.kind,
        ...(resolved.tooltip ? { title: resolved.tooltip } : {}),
      },
    });
  }

  function createLinkResolver(options = {}) {
    return (ref) => {
      const resolved = resolveInlineReference(ref, options);
      return resolved ? renderInlineReference(resolved, options) : null;
    };
  }

  function project(presentation, options = {}) {
    const t = typeof options.t === 'function' ? options.t : english;
    const activeIdentity = options.activeIdentity ? String(options.activeIdentity) : null;
    const identityRef = presentation && presentation.identity_ref ? String(presentation.identity_ref) : null;
    const identityMismatch = Boolean(activeIdentity && identityRef && activeIdentity !== identityRef);
    const includeArchived = options.includeArchived !== false;
    const hasDocuments = Boolean(options.liveDocuments);
    const hasFolders = Boolean(options.liveFolders);
    const selectedSet = options.selectedIds
      ? new Set(typeof options.selectedIds[Symbol.iterator] === 'function' ? options.selectedIds : [])
      : new Set();
    const rawItems = presentation && Array.isArray(presentation.items) ? presentation.items : [];

    const items = rawItems.map((entry) => {
      const kind = entry && entry.kind === 'folder' ? 'folder' : 'document';
      const id = String((entry && entry.id) || '');
      let title = String((entry && entry.title) || '');
      let path = entry && entry.path ? String(entry.path) : null;
      const note = entry && entry.note ? String(entry.note) : null;
      let archived = Boolean(entry && entry.archived);
      let immutable = Boolean(entry && entry.immutable);
      let available = Boolean(id) && !identityMismatch;
      let revealable = available;

      if (!identityMismatch && kind === 'document') {
        if (hasDocuments) {
          const live = lookup(options.liveDocuments, id);
          if (live) {
            available = true;
            if (live.title) title = String(live.title);
            if (live.path !== undefined) path = live.path ? String(live.path) : null;
            if (live.archived !== undefined) archived = Boolean(live.archived);
            if (live.immutable !== undefined) immutable = Boolean(live.immutable);
            revealable = !archived || includeArchived;
          } else if (archived && !includeArchived) {
            available = true;
            revealable = false;
          } else {
            available = false;
            revealable = false;
          }
        } else {
          revealable = available && (!archived || includeArchived);
        }
      } else if (!identityMismatch && kind === 'folder') {
        if (hasFolders) {
          const live = lookup(options.liveFolders, id);
          if (live) {
            available = true;
            if (live.title || live.name) title = String(live.title || live.name);
            if (live.path !== undefined) path = live.path ? String(live.path) : null;
            revealable = true;
          } else {
            available = false;
            revealable = false;
          }
        }
      }

      const badges = [];
      if (!available) {
        badges.push({ text: t('library.chatItems.unavailable'), variant: 'outline' });
      } else if (kind === 'document') {
        if (archived) badges.push({ text: t('search.archived'), variant: 'outline' });
        if (immutable) badges.push({ text: t('currentWork.received'), variant: 'info' });
      }
      const detail = [path, note].filter(Boolean).join(' · ');
      const selectable = kind === 'document' && available;
      const selected = selectable && selectedSet.has(id);
      return {
        kind,
        id,
        title,
        path,
        note,
        detail,
        archived,
        immutable,
        available,
        revealable,
        selectable,
        selected,
        badges,
      };
    });

    const documentIds = items
      .filter((item) => item.kind === 'document' && item.available && item.revealable)
      .map((item) => item.id);
    const selectableDocumentIds = items
      .filter((item) => item.selectable)
      .map((item) => item.id);
    const selectedCount = items.filter((item) => item.selected).length;
    const allSelected = selectableDocumentIds.length > 0 && selectedCount === selectableDocumentIds.length;
    const folderIds = items
      .filter((item) => item.kind === 'folder' && item.available)
      .map((item) => item.id);
    const heading = presentation && typeof presentation.heading === 'string' && presentation.heading.trim()
      ? presentation.heading.trim()
      : t('library.chatItems.defaultHeading');

    return {
      identityRef,
      heading,
      count: items.length,
      items,
      documentIds,
      selectableDocumentIds,
      selectedCount,
      allSelected,
      folderIds,
      canShowInLibrary: documentIds.length > 0 || folderIds.length === 1,
      showInLibrary: Boolean(presentation && presentation.show_in_library !== false),
    };
  }

  function body(Signal, document, model, options, t) {
    const header = document.createElement('div');
    header.className = 'library-chat-items__header';

    const titleWrap = document.createElement('div');
    titleWrap.className = 'library-chat-items__title';
    const title = document.createElement('strong');
    title.textContent = model.heading;
    titleWrap.appendChild(title);
    titleWrap.appendChild(Signal.badge({
      document,
      text: String(model.count),
      variant: 'outline',
    }));
    header.appendChild(titleWrap);

    const headerActions = document.createElement('div');
    headerActions.className = 'library-chat-items__header-actions';
    if (model.selectableDocumentIds.length > 0 && typeof options.onSelectAll === 'function') {
      headerActions.appendChild(Signal.button({
        document,
        text: model.allSelected ? t('library.selection.deselectAll') : t('library.selection.selectAll'),
        variant: 'quiet',
        leadingSymbol: model.allSelected ? 'close' : 'check_circle',
        onClick: () => options.onSelectAll(model.selectableDocumentIds, !model.allSelected),
        attributes: {
          'data-library-chat-select-all': '',
          'aria-pressed': String(model.allSelected),
        },
      }));
    }
    if (model.canShowInLibrary && typeof options.onShowInLibrary === 'function') {
      headerActions.appendChild(Signal.button({
        document,
        text: t('library.chatItems.showInLibrary'),
        variant: 'quiet',
        leadingSymbol: 'center_focus_strong',
        onClick: () => options.onShowInLibrary(model),
        attributes: { 'data-library-chat-show': '' },
      }));
    }
    if (headerActions.childNodes.length) header.appendChild(headerActions);

    const list = Signal.list({
      document,
      embedded: true,
      attributes: { 'data-library-chat-list': '' },
      items: model.items.map((item) => {
        const leading = Signal.materialIcon({
          document,
          symbol: item.kind === 'folder' ? 'folder' : 'description',
          size: 20,
        });
        const tile = Signal.listTile({
          document,
          title: item.title,
          ...(item.detail ? { detail: item.detail } : {}),
          ...(item.badges.length ? { status: item.badges } : {}),
          ...(item.available ? {
            interactive: true,
            onClick: () => {
              if (item.kind === 'folder') options.onRevealFolder?.(item.id);
              else options.onOpenDocument?.(item.id);
            },
          } : {}),
        });
        const selectBtn = item.selectable && typeof options.onToggleSelect === 'function'
          ? Signal.iconButton({
              document,
              symbol: item.selected ? 'check_circle' : 'radio_button_unchecked',
              variant: item.selected ? 'primary' : 'quiet',
              label: item.selected ? t('library.selection.deselect') : t('library.selection.select'),
              tooltip: true,
              onClick: (event) => {
                event?.stopPropagation?.();
                options.onToggleSelect(item.id);
              },
              attributes: {
                'aria-pressed': String(item.selected),
                'data-library-chat-select': item.id,
              },
            })
          : null;
        const revealBtn = item.kind === 'document' && item.revealable && typeof options.onRevealDocument === 'function'
          ? Signal.iconButton({
              document,
              symbol: 'center_focus_strong',
              variant: 'quiet',
              label: t('library.chatItems.revealInLibrary'),
              tooltip: true,
              onClick: (event) => {
                event?.stopPropagation?.();
                options.onRevealDocument(item.id);
              },
              attributes: { 'data-library-chat-reveal': item.id },
            })
          : null;
        const rowActions = [selectBtn, revealBtn].filter(Boolean);
        let trailing;
        if (rowActions.length === 1) {
          trailing = rowActions[0];
        } else if (rowActions.length > 1) {
          trailing = document.createElement('div');
          trailing.className = 'library-chat-items__row-actions';
          for (const action of rowActions) trailing.appendChild(action);
        }
        return Signal.listItem({
          document,
          id: item.id,
          leading,
          tile,
          ...(trailing ? { trailing } : {}),
          attributes: {
            'data-library-chat-item': item.id,
            'data-library-chat-kind': item.kind,
            ...(item.available ? {} : { 'data-unavailable': 'true' }),
            ...(item.selectable ? { 'data-selected': String(item.selected) } : {}),
          },
        });
      }),
    });

    return [header, list];
  }

  function renderSelectionBar(model, options = {}) {
    const items = model && Array.isArray(model.items) ? model.items : [];
    if (!items.length) return null;
    const document = options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    const chipsWrap = document.createElement('div');
    chipsWrap.className = 'library-selection-bar__chips';
    for (const item of items) {
      const label = item.path ? `${item.title} (${item.path})` : String(item.title || '');
      chipsWrap.appendChild(Signal.button({
        document,
        text: label,
        variant: 'quiet',
        leadingSymbol: 'close',
        onClick: () => options.onRemove?.(item.id),
        attributes: {
          'data-library-selected-chip': item.id,
          title: t('library.selection.deselect'),
        },
      }));
    }
    const showBtn = model.canShowInLibrary !== false && typeof options.onShowSelected === 'function'
      ? Signal.button({
          document,
          text: t('library.selection.showSelected'),
          variant: 'quiet',
          leadingSymbol: 'center_focus_strong',
          onClick: () => options.onShowSelected(model),
          attributes: { 'data-library-selection-show': '' },
        })
      : null;
    const clearBtn = typeof options.onClear === 'function'
      ? Signal.button({
          document,
          text: t('library.selection.clear'),
          variant: 'quiet',
          leadingSymbol: 'close',
          onClick: () => options.onClear(model),
          attributes: { 'data-library-selection-clear': '' },
        })
      : null;
    const actionList = [showBtn, clearBtn].filter(Boolean);
    return Signal.card({
      document,
      surface: 'info',
      className: 'library-selection-bar',
      title: t('library.selection.count', { count: items.length }),
      ...(actionList.length ? { actions: Signal.actionGroup({ document, actions: actionList }) } : {}),
      content: chipsWrap,
      attributes: { 'data-library-selection-bar': 'true' },
    });
  }

  function render(model, options = {}) {
    const document = options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    const element = document.createElement('div');
    element.className = 'msg assistant library-chat-items';
    element.setAttribute('data-library-chat-items', '');
    for (const part of body(Signal, document, model, options, t)) element.appendChild(part);
    return element;
  }

  function update(element, model, options = {}) {
    if (!element || typeof element.getAttribute !== 'function' || element.getAttribute('data-library-chat-items') == null) return false;
    const document = element.ownerDocument || options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    element.replaceChildren(...body(Signal, document, model, options, t));
    return true;
  }

  return { project, render, update, renderSelectionBar, resolveInlineReference, renderInlineReference, createLinkResolver };
});
