// GENERATED from design-system/startup.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
/* REQ-PAP-346 / DET-PAP-341: bundled pre-server surface; no library access. */
(function (root) {
  'use strict';
  root.PapyrusStartup = function (model) {
    const signal = root.PapyrusSignal;
    const total = Number.isSafeInteger(model.total) && model.total > 0 ? model.total : null;
    const completed = total == null ? null : Math.max(0, Math.min(Number(model.completed) || 0, total));
    const progress = signal.progress({ label: model.detail || model.message, value: total == null ? null : Math.min(99, Math.floor(100 * completed / total)), max: total == null ? null : 100 });
    // REQ-PAP-290 / DET-PAP-364 (issue #1309): while joining, the host names
    // the library's source computer and last change above the message, in the
    // Card's own supporting typography.
    const source = typeof model.source === 'string' && model.source.trim() ? model.source : null;
    const supporting = source
      ? [signal.node('div', { document, text: source, attributes: { 'data-startup-source': '' } }), signal.node('div', { document, text: model.message || '' })]
      : model.message || '';
    document.getElementById('startup').replaceChildren(signal.card({
      title: model.title || 'Papyrus', supporting, content: progress,
    }));
  };
  if (document.getElementById('startup')) root.PapyrusStartup({ title: 'Papyrus', message: '' });
})(globalThis);
