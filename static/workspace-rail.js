// REQ-PAP-367 / DET-PAP-362 (issue #1191): which workspace is visible and what
// the workspace rail shows for it. Pure; the shell adapter supplies its state.
(function installWorkspaceRail(root) {
  'use strict';
  // REQ-PAP-395 (issue #1481): People is a workspace, after Settings.
  // REQ-PAP-399 (issue #1565): Sharing (the rail's communications entry) too.
  // REQ-PAP-418 (issue #1697): the Store is a workspace, after Style.
  const WORKSPACES = Object.freeze(['library', 'document', 'style', 'store', 'people', 'communications', 'settings']);
  // The rail reuses the retired header controls' ids, so their hooks and
  // observers keep one meaning.
  const ITEMS = Object.freeze([
    { id: 'library', symbol: 'folder', group: 'primary', controlId: 'library-toggle', label: 'library' },
    { id: 'document', symbol: 'description', group: 'primary', controlId: 'rail-document', label: 'document' },
    { id: 'style', symbol: 'palette', group: 'primary', controlId: 'designs-button', label: 'style' },
    { id: 'store', symbol: 'storefront', group: 'primary', controlId: 'rail-store', label: 'store' },
    { id: 'people', symbol: 'groups', group: 'secondary', controlId: 'people-button', label: 'people' },
    { id: 'communications', symbol: 'inbox', group: 'secondary', controlId: 'peers-button', label: 'communications' },
    { id: 'outgoing', symbol: 'outbox', group: 'secondary', controlId: 'outgoing-queue-button', label: 'outgoing' },
    { id: 'settings', symbol: 'settings', group: 'secondary', controlId: 'settings-button', label: 'settings' },
  ]);
  // REQ-PAP-120: while a turn streams only the way back to work stays open.
  const WAITS_WHILE_WORKING = new Set(['people', 'communications', 'outgoing', 'settings']);
  // While Style is opening, saving, discarding or closing, its ways out wait,
  // as its Close button did.
  const WAITS_WHILE_LEAVING_BLOCKED = new Set(['library', 'document', 'settings']);

  function visibleWorkspace(state) {
    if (state.settings) return 'settings';
    if (state.people) return 'people';
    if (state.communications) return 'communications';
    if (state.store) return 'store';
    if (state.library) return 'library';
    if (state.style) return 'style';
    if (state.document) return 'document';
    return null;
  }

  // Counts arrive as numbers or as the sharing poll's capped badge text
  // ("3", "99+"); anything else is refused.
  function count(value, name) {
    if (value === '99+') return 100;
    const number = typeof value === 'string' && /^[0-9]+$/.test(value) ? Number(value) : value;
    if (!Number.isInteger(number) || number < 0) throw new TypeError(`invalid ${name} count`);
    return number;
  }
  function badge(value, color, id) {
    return value > 0 ? { content: value > 99 ? '99+' : String(value), color, ...(id ? { id } : {}) } : null;
  }

  function projection(state) {
    const workspace = state.workspace ?? null;
    if (workspace !== null && !WORKSPACES.includes(workspace)) throw new TypeError(`unknown workspace: ${workspace}`);
    const labels = state.labels || {};
    const needsYou = count(state.needsYou ?? 0, 'needs-you');
    const newCount = count(state.sharing?.newCount ?? 0, 'unseen');
    const attentionCount = count(state.sharing?.attentionCount ?? 0, 'attention');
    const badges = {
      library: badge(needsYou, 'caution'),
      communications: badge(newCount, 'info'),
      // The Outgoing count keeps the header badge's id (REQ-PAP-367).
      outgoing: badge(attentionCount, 'caution', 'sharing-activity-badge'),
    };
    const items = ITEMS.map((item) => {
      const noDocument = item.id === 'document' && !state.hasDocument;
      // Style keeps the Designs entry's own readiness (startup, presentation).
      const styleWaits = item.id === 'style' && state.styleAvailable === false;
      const leaveWaits = Boolean(state.leaveBlocked) && WAITS_WHILE_LEAVING_BLOCKED.has(item.id) && item.id !== workspace;
      const disabled = noDocument || styleWaits || leaveWaits || (Boolean(state.working) && WAITS_WHILE_WORKING.has(item.id));
      return {
        id: item.id,
        symbol: item.symbol,
        group: item.group,
        controlId: item.controlId,
        label: labels[item.label] || item.label,
        current: item.id === workspace && !disabled,
        disabled,
        disabledTooltip: noDocument ? labels.openFromLibrary : undefined,
        badge: badges[item.id] || null,
        visible: item.id === 'outgoing' ? Boolean(state.outgoingVisible) || attentionCount > 0 : true,
      };
    });
    return { items, attention: Object.values(badges).some(Boolean) };
  }

  // REQ-PAP-367 / DET-PAP-362 (issue #1409): the page title names the visible
  // workspace, so the macOS window title (REQ-PAP-059) follows it.
  function pageTitle({ workspace, documentTitle, labels }) {
    if (workspace === 'settings') return labels.settings;
    if (workspace === 'people') return labels.people;
    if (workspace === 'communications') return labels.communications;
    if (workspace === 'store') return labels.store;
    if (workspace === 'library') return labels.library;
    if (workspace === 'style') return labels.style;
    if (workspace === 'document') return String(documentTitle || '').trim() || labels.untitled;
    return labels.app;
  }

  const api = Object.freeze({ WORKSPACES, visibleWorkspace, projection, pageTitle });
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.PapyrusWorkspaceRail = api;
})(typeof window !== 'undefined' ? window : globalThis);
