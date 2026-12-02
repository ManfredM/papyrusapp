// Papyrus model-change abort (UT-PAP-317 / DET-PAP-221 / REQ-PAP-237).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusModelTurn = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Withdraw leftover load and turn presentation. Pure over the passed view
  // bag: callers own DOM lookup. A missing or already-detached pending node
  // is a no-op, not an exception.
  function abandonPresentation(view) {
    const bag = view || {};
    const pending = bag.pending;
    if (pending && typeof pending.remove === 'function' && pending.isConnected !== false) {
      try { pending.remove(); } catch { /* already detached */ }
    }
    if (typeof bag.clearComposerActivity === 'function') bag.clearComposerActivity();
    if (typeof bag.hideLoadDialog === 'function') bag.hideLoadDialog();
    if (typeof bag.hideComposerPrep === 'function') bag.hideComposerPrep();
  }

  // Classify a sendChat rejection. An AbortError with silentModelChange is a
  // model change (REQ-PAP-237), not Stop (REQ-PAP-047).
  function abortKind(error, flags) {
    if (!error || error.name !== 'AbortError') return 'other';
    if (flags && flags.silentModelChange) return 'model-change';
    return 'stop';
  }

  return { abandonPresentation, abortKind };
});
