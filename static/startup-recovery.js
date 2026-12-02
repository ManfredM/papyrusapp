// REQ-PAP-229 / DET-PAP-203: final browser-startup supervision.
// This deliberately owns no feature behavior. It is the last safe surface when
// application composition cannot finish far enough to render ordinary feedback.
(function startupRecoveryOwner(root) {
  'use strict';

  let failed = false;
  let blocked = [];

  // REQ-PAP-346 / DET-PAP-341: one boundary owns initial interactivity.
  function begin(document) {
    document.documentElement.dataset.papyrusStartup = 'starting';
    const waiting = document.getElementById('startup-waiting');
    if (waiting) waiting.hidden = false;
    blocked = [];
    for (const child of document.body.children) {
      if (child === waiting || child.id === 'startup-failure' || child.tagName === 'SCRIPT') continue;
      blocked.push([child, child.inert]);
      child.inert = true;
    }
  }

  function markReady(document) {
    if (failed) return;
    document.documentElement.dataset.papyrusStartup = 'ready';
    const waiting = document.getElementById('startup-waiting');
    if (waiting) waiting.hidden = true;
    for (const [child, inert] of blocked) child.inert = inert;
    blocked = [];
  }

  function presentFailure({ document, error, reload, logger = console }) {
    if (failed) return;
    failed = true;

    logger.error('Papyrus browser startup failed.', error);
    document.documentElement.dataset.papyrusStartup = 'failed';

    const waiting = document.getElementById('startup-waiting');
    if (waiting) waiting.hidden = true;
    const recovery = document.getElementById('startup-failure');
    const heading = document.getElementById('startup-failure-title');
    const reloadButton = document.getElementById('startup-reload');

    for (const child of document.body.children) {
      if (child === recovery || child.tagName === 'SCRIPT') continue;
      child.inert = true;
      child.setAttribute('aria-hidden', 'true');
    }

    recovery.hidden = false;
    heading.tabIndex = -1;
    heading.focus();

    let reloading = false;
    reloadButton.addEventListener('click', () => {
      if (reloading) return;
      reloading = true;
      reload();
    });
  }

  function start({ document, application, reload, logger = console }) {
    const fail = error => presentFailure({ document, error, reload, logger });
    try {
      begin(document);
      return Promise.resolve(application.start()).then(
        () => markReady(document),
        fail,
      );
    } catch (error) {
      fail(error);
      return Promise.resolve();
    }
  }

  root.PapyrusStartupRecovery = Object.freeze({ markReady, presentFailure, start });
})(window);
