// Papyrus — request-failure classifier (issue #175, DET-PAP-089, REQ-PAP-117).
// Served at /transport-failure.js, embedded in the binary via include_str!,
// loaded before app.js so the editor's fetch catch paths can consult it.
//
// PURE + TESTABLE. The one exported entry, `classifyRequestFailure`, maps a
// caught request error to exactly one of three outcomes, decided by the
// error's SHAPE — never by matching its message text, which is browser-specific
// ("Load failed" on Safari, "Failed to fetch" on Chrome, "NetworkError when
// attempting to fetch resource." on Firefox):
//
//   'abort'     — the user stopped the action (AbortController).
//   'transport' — the request produced no HTTP response, or its stream died
//                 mid-read: fetch and a streamed body read reject with a
//                 TypeError for every network-level failure (server not
//                 running, connection refused, connection dropped). The
//                 caller shows the localized unreachable-backend copy
//                 (t('error.unreachable')) instead of the raw wording.
//   'carried'   — everything else: errors the chrome itself threw, carrying
//                 server-provided or resolver-produced text that must be
//                 shown unchanged.
//
// A nullish error classifies as 'carried': a pathological catch never claims
// Papyrus is unreachable without evidence. tests/transport-failure.test.mjs
// pins the behaviour (UT-PAP-103).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusTransportFailure = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function classifyRequestFailure(error) {
    if (!error || typeof error !== 'object') return 'carried';
    if (error.name === 'AbortError') return 'abort';
    if (error.name === 'TypeError') return 'transport';
    return 'carried';
  }

  return { classifyRequestFailure };
});
