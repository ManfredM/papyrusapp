// Papyrus Web shell bootstrap: supports both the standalone core harness
// (web/index.html) and the assembled full Signal UI (web/dist/index.html),
// in either persistent OPFS or temporary memory-only mode (REQ-PAP-444, REQ-PAP-447).
(function () {
  'use strict';

  const scriptUrl = document.currentScript?.src || window.location.href;
  const webBase = new URL('./', scriptUrl);
  const wasmUrl = webBase.pathname.endsWith('/web/')
    ? new URL('../papyrus_web_wasm.wasm', webBase).pathname
    : new URL('./dist/papyrus_web_wasm.wasm', webBase).pathname;
  const workerUrl = new URL('./core-worker.js', webBase).pathname;

  let sessionMode = 'persistent';
  try {
    const queryMode = new URLSearchParams(window.location.search).get('session');
    if (queryMode === 'temporary' || queryMode === 'persistent') {
      sessionStorage.setItem('papyrus-web-session-mode', queryMode);
    }
    sessionMode = sessionStorage.getItem('papyrus-web-session-mode') || 'persistent';
  } catch (_) {}

  const wasmIntegrity =
    document.querySelector('meta[name="papyrus-wasm-integrity"]')?.getAttribute('content')?.trim() || '';
  const coordinator = window.PapyrusWebCoordinator.create({
    workerUrl,
    wasmUrl,
    wasmIntegrity,
    mode: sessionMode,
    onRoleChange(role) {
      const badge = document.getElementById('worker-role-badge');
      if (badge) badge.textContent = 'Worker: ' + role;
      const bar = document.getElementById('papyrus-web-cloud-bar');
      if (bar) bar.setAttribute('data-worker-role', role);
    },
  });

  const custody = window.PapyrusWebKeyCustody.create();
  let webConfigPromise = null;
  function loadWebConfig() {
    if (!webConfigPromise) {
      webConfigPromise = fetch('/web-config.json', { cache: 'no-store' })
        .then((r) => (r.ok ? r.json() : {}))
        .catch(() => ({}));
    }
    return webConfigPromise;
  }

  const webFetch = window.PapyrusWebAppAdapter
    ? window.PapyrusWebAppAdapter.create({
      coordinator,
      custody,
      llmDriver: window.PapyrusWebLlmDriver || null,
      vaultSync: window.PapyrusWebVaultSync || null,
      getConfig: loadWebConfig,
      mode: sessionMode,
      origin: window.location.origin,
    })
    : null;

  if (webFetch) {
    webFetch.loadConfig();
    webFetch.installOnWindow(window);
  } else {
    const fallbackFetch = window.PapyrusWebTransport.createWebFetch({
      coordinator,
      origin: window.location.origin,
    });
    window.__PAPYRUS_WEB_FETCH__ = fallbackFetch;
  }

  let cloudUi = null;
  function initCloudUi() {
    if (cloudUi || !window.PapyrusWebCloudUi || !webFetch) return;
    if (!document.getElementById('papyrus-web-cloud-bar') && document.body && (document.querySelector('[data-surface-mount="header"]') || document.querySelector('main'))) {
      cloudUi = window.PapyrusWebCloudUi.mount({
        doc: document,
        adapter: webFetch,
        vaultSync: window.PapyrusWebVaultSync,
        custody,
        coordinator,
        getConfig: loadWebConfig,
      });
    }
  }
  initCloudUi();
  if (!cloudUi && document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initCloudUi);
  }

  window.PapyrusWebShell = {
    mode: sessionMode,
    coordinator,
    webFetch: window.__PAPYRUS_WEB_FETCH__,
    get cloudUi() {
      return cloudUi;
    },
    media: window.PapyrusWebMedia,
    vaultSync: window.PapyrusWebVaultSync,
    llmDriver: window.PapyrusWebLlmDriver,
    loadWebConfig,
  };
})();
