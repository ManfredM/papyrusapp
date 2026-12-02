// Papyrus — editor connection watchdog (issue #217, DET-PAP-109, REQ-PAP-136).
// Served at /update-watchdog.js, embedded in the binary via include_str!,
// loaded before app.js so the editor can reload itself after an update.
//
// PURE + TESTABLE core. `nextWatchdogState(prev, reachable)` is the edge
// machine app.js folds each authenticated liveness probe through. Papyrus is a
// node meant to stay running for days; when it updates, the host restarts the
// server and — because the graceful shutdown carried the session token forward
// (DET-PAP-108) and suppressed opening a second browser tab (DD-080) — the ONE
// open editor tab is expected to return itself. This machine decides when: it
// reports `reload = true` exactly on the server's down -> up recovery (the brief
// outage of the swap, then back), and only once the server has been seen up at
// least once, so a broken cold load can never loop. tests/update-watchdog.test.mjs
// pins the behaviour (UT-PAP-132).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusUpdateWatchdog = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // The state before any probe: the server has not yet been seen up, so a
  // first failure (a still-starting or broken load) never triggers a reload.
  const INITIAL = Object.freeze({ everUp: false, wasDown: false });

  // Fold one probe result into the next state. `reload` is true precisely on
  // the down -> up transition, and only after the server has been seen up.
  function nextWatchdogState(prev, reachable) {
    const state = prev || INITIAL;
    const up = !!reachable;
    if (!state.everUp) return { everUp: up, wasDown: false, reload: false };
    if (!up) return { everUp: true, wasDown: true, reload: false };
    return { everUp: true, wasDown: false, reload: state.wasDown === true };
  }

  return { INITIAL, nextWatchdogState };
});
