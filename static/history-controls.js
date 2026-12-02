// Papyrus — pure undo/redo presentation and shortcut decisions (DET-PAP-189).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusHistoryControls = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const KIND_KEYS = {
    direct: 'history.kind.direct', assistant: 'history.kind.assistant',
    image: 'history.kind.image', state: 'history.kind.state',
    design: 'history.kind.design', review: 'history.kind.review',
    state_cleared: 'history.kind.stateCleared',
  };

  function operation(kind, translate) {
    return translate(KIND_KEYS[kind] || KIND_KEYS.direct);
  }

  function presentation(view, translate) {
    const undoOperation = view?.undo ? operation(view.undo.kind, translate) : null;
    const redoOperation = view?.redo ? operation(view.redo.kind, translate) : null;
    return {
      undo: {
        disabled: !undoOperation,
        label: undoOperation ? translate('history.undo', { operation: undoOperation })
          : translate('history.undoEmpty'),
      },
      redo: {
        disabled: !redoOperation,
        label: redoOperation ? translate('history.redo', { operation: redoOperation })
          : translate('history.redoEmpty'),
      },
    };
  }

  function shortcut(input, isMac, view) {
    if (!input || input.defaultPrevented || input.dialogOpen || input.streaming
        || input.targetInteractive || input.altKey) return null;
    const primary = isMac ? input.metaKey && !input.ctrlKey : input.ctrlKey && !input.metaKey;
    if (!primary) return null;
    const key = String(input.key || '').toLowerCase();
    const direction = key === 'z' && !input.shiftKey ? 'undo'
      : ((key === 'z' && input.shiftKey) || (key === 'y' && !input.shiftKey) ? 'redo' : null);
    return direction && view?.[direction] ? direction : null;
  }

  return { operation, presentation, shortcut };
});
