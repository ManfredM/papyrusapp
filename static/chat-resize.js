// Papyrus desktop chat sizing (UT-PAP-065 / DET-PAP-057 / REQ-PAP-087).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusChatResize = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function finite(value) {
    const number = Number(value);
    return Number.isFinite(number) ? number : null;
  }

  function clamp(value, minimum, maximum) {
    const number = finite(value);
    return Math.min(maximum, Math.max(minimum, number === null ? minimum : number));
  }

  function bounds(editorWidth, minimumChat = 280, minimumCanvas = 480, handleWidth = 12) {
    const width = Math.max(0, finite(editorWidth) || 0);
    return { minimum: minimumChat, maximum: Math.max(minimumChat, width - minimumCanvas - handleWidth) };
  }

  function parsePreference(raw, fallback = 340) {
    const value = finite(raw);
    return value !== null && value > 0 ? value : fallback;
  }

  function keyboardWidth(key, current, range, shiftKey) {
    const step = shiftKey ? 64 : 16;
    if (key === 'Home') return range.minimum;
    if (key === 'End') return range.maximum;
    if (key === 'ArrowLeft') return clamp(current + step, range.minimum, range.maximum);
    if (key === 'ArrowRight') return clamp(current - step, range.minimum, range.maximum);
    return null;
  }

  return { bounds, clamp, parsePreference, keyboardWidth };
});
