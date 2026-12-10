// Canonical Signal Cloud Status Pill & Web Vault Controller for Papyrus Web
// (REQ-PAP-446, REQ-PAP-447, DET-PAP-470, issues #1952, #1964).
// Renders a compact top bar (#papyrus-web-cloud-bar) with #papyrus-web-preview-badge
// and clickable Signal status pill #papyrus-web-status-pill (opening Settings -> Vault),
// plus #papyrus-web-conflict-banner. All Vault/device UI lives inside Settings -> Vault
// and Settings -> Connectivity.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebCloudUi = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function mount({
    doc = globalThis.document,
    adapter,
    vaultSync,
    custody,
    coordinator = null,
    getConfig = async () => ({}),
    onSyncPulled = async () => {},
  } = {}) {
    if (!doc || !doc.body) return null;
    if (doc.getElementById('papyrus-web-cloud-bar')) return null;

    const win = doc.defaultView || (typeof globalThis !== 'undefined' ? globalThis : {});
    const Signal = win.PapyrusSignal || (typeof globalThis !== 'undefined' ? globalThis.PapyrusSignal : null) || null;
    const NAV_PERSIST_CALLED = Symbol('persist');

    let currentSync = null;
    let pullInFlight = null;
    let pullQueued = false;
    let syncingNow = false;
    const isTemporaryMode = adapter?.mode === 'temporary';
    const vaultCustody = custody || adapter?.custody || null;
    const pairingCrypto =
      coordinator && typeof coordinator.callHttp === 'function' && typeof vaultSync?.createWasmPairingCrypto === 'function'
        ? vaultSync.createWasmPairingCrypto((req) => coordinator.callHttp(req))
        : null;
    const recoveryCrypto =
      coordinator && typeof coordinator.callHttp === 'function' && typeof vaultSync?.createWasmVaultRecoveryCrypto === 'function'
        ? vaultSync.createWasmVaultRecoveryCrypto((req) => coordinator.callHttp(req))
        : null;
    const VAULT_CUSTODY_SERVICE = 'Papyrus Vault';
    const VAULT_STORAGE_KEYS = {
      account: 'papyrus-web-vault-account',
      token: 'papyrus-web-device-token',
      masterKey: 'papyrus-web-vault-master-b64',
    };
    let currentAccount = '';
    let currentToken = '';
    let masterKeyB64 = '';
    let providerKeySyncEnabled = isTemporaryMode ? true : (localStorage.getItem('papyrus-web-pk-sync') !== 'false');
    let activePairing = null;
    let pendingSasApproval = null;
    let pairStatusText = '';
    let approveStatusText = '';
    let recoveryStatusText = '';
    let connectedDevices = [];
    let pendingLocalMerge = null;
    let isLocalDev = false;
    let allowPreviewKey = false;
    let pendingPreviewKey = '';
    let focusPollHandle = null;
    let pollTimer = null;
    const PREVIEW_KEY_STORAGE = 'papyrus-preview-store-key';

    function isPreviewOrLocalDevEnv(env) {
      return env === 'preview' || env === 'local-dev';
    }

    function isLoopbackOrigin(loc) {
      const hostname = String(loc?.hostname || '').toLowerCase();
      if (hostname === '127.0.0.1' || hostname === 'localhost' || hostname === '::1' || hostname === '[::1]') {
        return true;
      }
      try {
        const parsedHost = new URL(String(loc?.origin || '')).hostname.toLowerCase();
        return parsedHost === '127.0.0.1' || parsedHost === 'localhost' || parsedHost === '::1' || parsedHost === '[::1]';
      } catch (_) {
        return false;
      }
    }

    function capturePreviewKeyFromHash() {
      const rawHash = String(win.location?.hash || '');
      const m = /(?:^#|&)preview_key=([A-Za-z0-9._~-]+)/.exec(rawHash);
      if (!m) return;
      pendingPreviewKey = m[1];
      if (!/^#connect=/.test(rawHash)) {
        try {
          win.history?.replaceState?.(null, '', `${win.location.pathname || '/'}${win.location.search || ''}`);
        } catch (_) {}
      }
    }

    function getPreviewStoreKey() {
      if (!allowPreviewKey) return '';
      if (pendingPreviewKey) return pendingPreviewKey;
      try { return String(win.sessionStorage?.getItem(PREVIEW_KEY_STORAGE) || '').trim(); } catch (_) { return ''; }
    }

    async function storeFetch(input, init = {}) {
      await configReady;
      const doFetch = typeof win.fetch === 'function' ? win.fetch.bind(win) : (...args) => globalThis.fetch(...args);
      const key = getPreviewStoreKey();
      if (!key) return doFetch(input, init);
      const headers = new Headers(init.headers || {});
      headers.set('X-Papyrus-Test-Key', key);
      return doFetch(input, { ...init, headers });
    }

    capturePreviewKeyFromHash();
    const configReady = Promise.resolve(getConfig?.())
      .catch(() => ({}))
      .then((cfg) => {
        const env = cfg?.environment;
        allowPreviewKey = isPreviewOrLocalDevEnv(env);
        isLocalDev = env === 'local-dev' && isLoopbackOrigin(win.location);
        if (allowPreviewKey) {
          if (pendingPreviewKey) {
            try { win.sessionStorage?.setItem(PREVIEW_KEY_STORAGE, pendingPreviewKey); } catch (_) {}
          }
        } else {
          pendingPreviewKey = '';
          try { win.sessionStorage?.removeItem(PREVIEW_KEY_STORAGE); } catch (_) {}
        }
        return cfg || {};
      });

    if (adapter?.mode !== 'temporary' && typeof win.navigator?.storage?.persist === 'function' && !win[NAV_PERSIST_CALLED]) {
      win[NAV_PERSIST_CALLED] = true;
      void win.navigator.storage.persist().catch(() => {});
    }

    const style = doc.createElement('style');
    style.textContent = [
      '#papyrus-web-cloud-bar { box-sizing: border-box; position: relative; z-index: calc(var(--layer-header, 20) + 1); display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--space-related, 8px); padding: 4px var(--space-content, 16px); border-block-end: var(--stroke-structural, 1px) solid var(--edge-quiet, #d8dee6); background: var(--surface-panel, #f6f8fa); font-size: var(--type-caption, 12px); }',
      '@media (min-width: 961px) { body:has(#workspace-rail) #papyrus-web-cloud-bar { margin-inline-start: calc(-1 * var(--measure-nav-rail)); inline-size: calc(100% + var(--measure-nav-rail)); } body:has(#papyrus-web-cloud-bar) #workspace-rail { inset-block-start: var(--papyrus-web-cloud-bar-height, 0px); block-size: calc(100% - var(--papyrus-web-cloud-bar-height, 0px)); } }',
      '@media (max-width: 600px) { #papyrus-web-cloud-bar { padding: 4px var(--space-related, 8px); } }',
      '#papyrus-web-cloud-bar .badge { align-self: center; flex: none; }',
      '#papyrus-web-status-pill { margin-inline-start: auto; padding: 0; border: 0; background: transparent; cursor: pointer; display: inline-flex; align-items: center; font: inherit; color: inherit; }',
      '#papyrus-web-status-pill:focus-visible { outline: 2px solid var(--accent-focus, #1d4ed8); outline-offset: 2px; border-radius: var(--radius-pill, 999px); }',
      '#papyrus-web-conflict-banner { margin: var(--space-related, 8px) var(--space-content, 16px); }',
      '#settings-vault-pair-code-out { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: var(--type-title, 1.25rem); font-weight: var(--weight-bold, 700); letter-spacing: 0.12em; padding: var(--space-related, 8px) var(--space-content, 16px); border-radius: var(--radius-control, 8px); background: var(--surface-recessed, #edf1f5); border: var(--stroke-structural, 1px) solid var(--edge-quiet, #d8dee6); inline-size: fit-content; }',
    ].join('\n');
    doc.head.appendChild(style);

    const bar = doc.createElement('section');
    bar.id = 'papyrus-web-cloud-bar';
    bar.setAttribute('aria-label', 'Papyrus Web storage and sync');

    const previewTooltip = 'Early web preview of Papyrus. Some desktop features are not yet available here.';
    const previewBadge = Signal && typeof Signal.badge === 'function'
      ? Signal.badge({
          document: doc,
          text: 'Experience preview',
          variant: 'info',
          tooltip: previewTooltip,
          attributes: { id: 'papyrus-web-preview-badge' },
        })
      : (() => {
          const el = doc.createElement('span');
          el.id = 'papyrus-web-preview-badge';
          el.className = 'badge badge--info';
          el.setAttribute('data-info-tooltip', previewTooltip);
          el.setAttribute('tabindex', '0');
          el.textContent = 'Experience preview';
          return el;
        })();

    const pillTooltip = 'Your library stays private in this browser. Loaded from app.papyrusapp.net rather than a signed desktop app. Click to open Vault settings.';
    const statusPillBtn = doc.createElement('button');
    statusPillBtn.id = 'papyrus-web-status-pill';
    statusPillBtn.type = 'button';
    statusPillBtn.setAttribute('aria-label', 'Open Vault settings');
    statusPillBtn.setAttribute('data-info-tooltip', pillTooltip);
    statusPillBtn.innerHTML = '<span id="papyrus-web-session-badge" class="badge badge--outline"><span class="badge__label">Local only</span></span>';

    bar.append(previewBadge, statusPillBtn);

    const conflictBanner = doc.createElement('section');
    conflictBanner.id = 'papyrus-web-conflict-banner';
    conflictBanner.className = 'card card-content card--surface-caution';
    conflictBanner.hidden = true;
    conflictBanner.innerHTML = `
      <div class="card__supporting"><p id="papyrus-web-conflict-text"></p></div>
      <div class="card__actions">
        <button id="papyrus-web-conflict-dismiss" class="btn btn--secondary" type="button">Dismiss</button>
      </div>
    `;

    doc.body.insertBefore(bar, doc.body.firstChild);
    doc.body.insertBefore(conflictBanner, bar.nextSibling);

    function syncBarHeight() {
      const h = bar.getBoundingClientRect?.().height;
      if (Number.isFinite(h) && h >= 0) {
        doc.documentElement.style.setProperty('--papyrus-web-cloud-bar-height', `${h}px`);
      }
    }
    syncBarHeight();
    if (typeof win.requestAnimationFrame === 'function') {
      win.requestAnimationFrame(syncBarHeight);
    }
    let barObserver = null;
    if (typeof win.ResizeObserver === 'function') {
      barObserver = new win.ResizeObserver(syncBarHeight);
      barObserver.observe(bar);
    }

    const badgeEl = doc.getElementById('papyrus-web-session-badge');
    const conflictTextEl = doc.getElementById('papyrus-web-conflict-text');
    doc.getElementById('papyrus-web-conflict-dismiss').addEventListener('click', () => {
      conflictBanner.hidden = true;
    });

    function isLinked() {
      return Boolean(currentAccount && currentToken && parseValidatedMasterKeyBytes(masterKeyB64));
    }

    function openVaultSettings(page = 'vault') {
      win.__PAPYRUS_PENDING_SETTINGS_PAGE__ = page;
      win.dispatchEvent(new CustomEvent('papyrus-open-settings', { detail: { page } }));
    }

    statusPillBtn.addEventListener('click', () => openVaultSettings('vault'));

    function renderPairingQrDataUri(shortCode, pkCommit) {
      if (!shortCode) return null;
      try {
        const qrLib = win.PapyrusQrSvg || (typeof globalThis !== 'undefined' ? globalThis.PapyrusQrSvg : null) || (typeof module !== 'undefined' && typeof require === 'function' ? require('./qr-svg.js') : null);
        if (qrLib && typeof qrLib.renderQrDataUri === 'function') {
          const payload = pkCommit ? `papyrus-pair://v1/${shortCode}#pk=${pkCommit}` : `papyrus-pair://v1/${shortCode}`;
          return qrLib.renderQrDataUri(payload, { size: 192 });
        }
      } catch (_) {}
      return null;
    }

    function buildStateSnapshot() {
      const linked = isLinked();
      const temporary = adapter.mode === 'temporary';
      return {
        state: linked ? 'on' : 'off',
        linked,
        temporary,
        running: false,
        syncing: syncingNow,
        connected: linked,
        account_id: currentAccount || null,
        active_pairing: activePairing
          ? {
              shortCode: activePairing.shortCode,
              pairId: activePairing.pairId,
              sasCode: activePairing.sasCode || null,
              qrDataUri: renderPairingQrDataUri(activePairing.shortCode, activePairing.requesterPkCommit),
            }
          : null,
        pending_sas_approval: pendingSasApproval
          ? {
              pairId: pendingSasApproval.pairId,
              label: pendingSasApproval.requesterLabel || 'Other device',
              sasCode: pendingSasApproval.sasCode,
            }
          : null,
        pair_status: pairStatusText || '',
        approve_status: approveStatusText || '',
        recovery_status: recoveryStatusText || '',
        qr_scan_supported: typeof win.BarcodeDetector === 'function' && Boolean(win.navigator?.mediaDevices?.getUserMedia),
        devices: connectedDevices,
        pending_local_merge: pendingLocalMerge,
        provider_key_sync: providerKeySyncEnabled,
        is_local_dev: isLocalDev,
      };
    }

    function emitVaultChanged() {
      win.dispatchEvent(new CustomEvent('papyrus-web-vault-changed', { detail: buildStateSnapshot() }));
    }

    function updateBadge() {
      const temporary = adapter.mode === 'temporary';
      const linked = isLinked();
      let labelText = 'Local only';
      let variant = 'outline';
      if (pendingLocalMerge && pendingLocalMerge.count > 0) {
        labelText = 'Finish Vault setup';
        variant = 'caution';
      } else if (linked && syncingNow) {
        labelText = temporary ? 'Temporary session · Syncing Vault…' : 'Syncing Vault…';
        variant = 'live';
      } else if (linked) {
        labelText = temporary ? 'Temporary session · Vault synced' : 'Vault synced';
        variant = temporary ? 'caution' : 'success';
      } else if (temporary) {
        labelText = 'Temporary session';
        variant = 'caution';
      }
      badgeEl.className = `badge badge--${variant}`;
      const labelSpan = badgeEl.querySelector('.badge__label');
      if (labelSpan) labelSpan.textContent = labelText;
      else badgeEl.textContent = labelText;
    }

    function base64ToBytes(b64) {
      const clean = String(b64 || '').trim().replace(/-/g, '+').replace(/_/g, '/');
      const pad = clean.length % 4 === 0 ? '' : '='.repeat(4 - (clean.length % 4));
      const bin = atob(clean + pad);
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
      return out;
    }

    function parseValidatedMasterKeyBytes(b64) {
      if (typeof b64 !== 'string' || !b64.trim()) return null;
      try {
        const bytes = base64ToBytes(b64);
        return bytes instanceof Uint8Array && bytes.byteLength === 32 ? bytes : null;
      } catch (_) {
        return null;
      }
    }

    async function refreshConnectedDevices() {
      if (!isLinked() || !vaultSync || typeof vaultSync.listDevices !== 'function') {
        connectedDevices = [];
        return [];
      }
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin) return connectedDevices;
      const list = await vaultSync.listDevices({
        storeOrigin: cfg.storeOrigin,
        deviceToken: currentToken,
        fetchImpl: storeFetch,
      }).catch(() => connectedDevices);
      connectedDevices = Array.isArray(list) ? list : [];
      return connectedDevices;
    }

    async function countLocalDocuments() {
      try {
        const res = await adapter.fetchHandler('/api/documents', { method: 'GET' });
        const body = await res.json();
        return Array.isArray(body) ? body.length : 0;
      } catch {
        return 0;
      }
    }

    async function runSerializedPull(sync) {
      if (!sync) return null;
      let res;
      syncingNow = true;
      updateBadge();
      emitVaultChanged();
      try {
        res = await sync.pullIndex({ localRevisions: adapter.localRevisions });
        const applied = await adapter.applyRemotePull(res, sync);
        await onSyncPulled(res);
        if (typeof pairStatusText === 'string' && pairStatusText.startsWith('Sync failed:')) {
          pairStatusText = '';
        }
        win.dispatchEvent(new CustomEvent('papyrus-web-sync-pulled', { detail: { ...res, applied } }));
      } catch (err) {
        console.warn('[Papyrus Web Vault] sync failed:', err);
        pairStatusText = `Sync failed: ${err?.message || err}`;
        throw err;
      } finally {
        syncingNow = false;
        updateBadge();
        emitVaultChanged();
      }
      return res;
    }

    async function pullWith(sync) {
      if (!sync) return null;
      if (pullInFlight) {
        pullQueued = true;
        return pullInFlight;
      }
      const runner = (async () => {
        let lastRes = null;
        do {
          pullQueued = false;
          lastRes = await runSerializedPull(sync);
        } while (pullQueued && currentSync === sync);
        return lastRes;
      })();
      pullInFlight = runner;
      try {
        return await runner;
      } finally {
        if (pullInFlight === runner) pullInFlight = null;
      }
    }

    async function activateSyncFromCredentials({ skipInitialPull = false } = {}) {
      await credentialsReady;
      const cfg = (await getConfig()) || {};
      isLocalDev = cfg.environment === 'local-dev';
      const mk = parseValidatedMasterKeyBytes(masterKeyB64);
      if (!cfg.storeOrigin || !currentAccount || !currentToken || !mk || !vaultSync) {
        if (currentSync) {
          currentSync.destroy();
          currentSync = null;
        }
        adapter?.setVaultSyncInstance?.(null);
        if (currentAccount && currentToken && !mk) {
          pairStatusText = 'Vault encryption key is missing. Reconnect or unlock with your recovery code to resume sync.';
        }
        updateBadge();
        emitVaultChanged();
        return null;
      }
      if (pendingLocalMerge && pendingLocalMerge.count > 0) {
        updateBadge();
        emitVaultChanged();
        return null;
      }
      if (currentSync) currentSync.destroy();
      const seqStorageKey = `papyrus-web-vault-seq-v1:${currentAccount}`;
      let initialRecordSeqs = null;
      if (!isTemporaryMode) {
        try {
          const savedSeqs = localStorage.getItem(seqStorageKey);
          if (savedSeqs) {
            const parsed = JSON.parse(savedSeqs);
            if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
              initialRecordSeqs = parsed;
            }
          }
        } catch (_) {}
      }
      const syncInstance = vaultSync.create({
        storeOrigin: cfg.storeOrigin,
        accountId: currentAccount,
        getDeviceToken: () => currentToken,
        masterKeyBytes: mk,
        deviceLabel: 'Papyrus Web',
        providerKeySyncEnabled,
        initialRecordSeqs,
        onRecordSeqChange(_key, _seq, allSeqs) {
          if (isTemporaryMode) return;
          try {
            localStorage.setItem(seqStorageKey, JSON.stringify(allSeqs));
          } catch (_) {}
        },
        fetchImpl: storeFetch,
        onConflict(notice) {
          conflictTextEl.textContent = notice.notice || 'Conflict copy created from another computer.';
          conflictBanner.hidden = false;
        },
      });
      currentSync = syncInstance;
      adapter.setVaultSyncInstance(currentSync);
      focusPollHandle?.stop?.();
      focusPollHandle = currentSync.startFocusAndPollSync({
        intervalMs: 30000,
        getLocalRevisions: () => adapter.localRevisions,
        runPull: () => pullWith(syncInstance),
      });
      await refreshConnectedDevices().catch(() => {});
      updateBadge();
      emitVaultChanged();
      if (!skipInitialPull) {
        void pullWith(currentSync).catch(() => {});
      }
      return currentSync;
    }

    async function syncNow() {
      await credentialsReady;
      const sync = currentSync || (await activateSyncFromCredentials({ skipInitialPull: true }));
      const out = await pullWith(sync);
      await refreshConnectedDevices().catch(() => {});
      updateBadge();
      emitVaultChanged();
      return out;
    }

    function clearLegacyStorageCredentials() {
      try {
        localStorage.removeItem(VAULT_STORAGE_KEYS.account);
        localStorage.removeItem(VAULT_STORAGE_KEYS.token);
        localStorage.removeItem(VAULT_STORAGE_KEYS.masterKey);
      } catch (_) {}
    }

    async function persistSessionCredentials() {
      clearLegacyStorageCredentials();
      if (adapter?.mode === 'temporary' || !vaultCustody) return;
      if (currentAccount && typeof vaultCustody.wrapSecret === 'function') {
        await vaultCustody.wrapSecret(VAULT_CUSTODY_SERVICE, 'account-id', currentAccount).catch(() => {});
      }
      if (currentToken && typeof vaultCustody.wrapSecret === 'function') {
        await vaultCustody.wrapSecret(VAULT_CUSTODY_SERVICE, 'device-token', currentToken).catch(() => {});
      }
      if (masterKeyB64 && typeof vaultCustody.wrapSecret === 'function') {
        await vaultCustody.wrapSecret(VAULT_CUSTODY_SERVICE, 'master-key', masterKeyB64).catch(() => {});
      }
    }

    async function loadPersistedCredentials() {
      if (isTemporaryMode) return;
      let loadedAccount = '';
      let loadedToken = '';
      let loadedMaster = '';
      if (vaultCustody && typeof vaultCustody.unwrapSecret === 'function') {
        const [a, t, m] = await Promise.all([
          vaultCustody.unwrapSecret(VAULT_CUSTODY_SERVICE, 'account-id').catch(() => null),
          vaultCustody.unwrapSecret(VAULT_CUSTODY_SERVICE, 'device-token').catch(() => null),
          vaultCustody.unwrapSecret(VAULT_CUSTODY_SERVICE, 'master-key').catch(() => null),
        ]);
        loadedAccount = a || '';
        loadedToken = t || '';
        loadedMaster = m || '';
      }
      let legacyAccount = '';
      let legacyToken = '';
      let legacyMaster = '';
      try {
        legacyAccount = localStorage.getItem(VAULT_STORAGE_KEYS.account) || '';
        legacyToken = localStorage.getItem(VAULT_STORAGE_KEYS.token) || '';
        legacyMaster = localStorage.getItem(VAULT_STORAGE_KEYS.masterKey) || '';
      } catch (_) {}
      const hadLegacy = Boolean(legacyAccount || legacyToken || legacyMaster);
      if (!currentAccount) currentAccount = loadedAccount || legacyAccount;
      if (!currentToken) currentToken = loadedToken || legacyToken;
      if (!masterKeyB64) masterKeyB64 = loadedMaster || legacyMaster;
      if (hadLegacy) {
        await persistSessionCredentials();
      }
    }

    const credentialsReady = loadPersistedCredentials().catch(() => {});

    async function linkExistingVault({ accountId, deviceToken, vaultMasterKeyB64, skipMergePrompt = false }) {
      await credentialsReady;
      if (!accountId || !deviceToken || !parseValidatedMasterKeyBytes(vaultMasterKeyB64)) {
        throw new Error('Vault master key is missing or invalid.');
      }
      const prevAccount = currentAccount;
      currentAccount = accountId;
      currentToken = deviceToken;
      masterKeyB64 = String(vaultMasterKeyB64).trim();
      await persistSessionCredentials();
      const sameAccountReconnect = Boolean(prevAccount && currentAccount && prevAccount === currentAccount);
      const localCount = (skipMergePrompt || sameAccountReconnect) ? 0 : await countLocalDocuments();
      if (localCount > 0) {
        pendingLocalMerge = { count: localCount };
        await refreshConnectedDevices().catch(() => {});
        updateBadge();
        emitVaultChanged();
        openVaultSettings('vault');
        return null;
      }
      pendingLocalMerge = null;
      syncingNow = true;
      updateBadge();
      emitVaultChanged();
      try {
        const sync = await activateSyncFromCredentials({ skipInitialPull: true });
        await syncNow();
        return sync;
      } finally {
        syncingNow = false;
        updateBadge();
        emitVaultChanged();
      }
    }

    async function resolveLocalDrafts(choice) {
      if (!isLinked()) return buildStateSnapshot();
      const prevMerge = pendingLocalMerge;
      pendingLocalMerge = null;
      syncingNow = true;
      updateBadge();
      emitVaultChanged();
      try {
        if (choice === 'discard') {
          await adapter.deleteAllLocalDocuments?.();
          await activateSyncFromCredentials({ skipInitialPull: true });
          await syncNow();
          return buildStateSnapshot();
        }
        await activateSyncFromCredentials({ skipInitialPull: true });
        await adapter.pushAllLocalDocumentsToVault?.();
        await syncNow();
        return buildStateSnapshot();
      } catch (err) {
        pendingLocalMerge = prevMerge;
        throw err;
      } finally {
        syncingNow = false;
        updateBadge();
        emitVaultChanged();
      }
    }

    async function startPairingFlow() {
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin) {
        pairStatusText = 'Store URL not configured in web-config.json.';
        emitVaultChanged();
        return null;
      }
      if (pollTimer) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
      activePairing = await vaultSync.startPairing({
        storeOrigin: cfg.storeOrigin,
        label: navigator.userAgent.includes('Safari') && !navigator.userAgent.includes('Chrome') ? 'Safari Web' : 'Browser Web',
        fetchImpl: storeFetch,
        pairingCrypto,
      });
      pairStatusText = 'Waiting for approval from your signed-in computer or browser…';
      emitVaultChanged();

      pollTimer = setInterval(async () => {
        try {
          const res = await vaultSync.pollAndClaimPairing({
            storeOrigin: cfg.storeOrigin,
            pairingSession: activePairing,
            fetchImpl: storeFetch,
            pairingCrypto,
          });
          if (res.status === 'sas_commit') {
            pairStatusText = 'Verifying connection with the approving device…';
            emitVaultChanged();
          } else if (res.status === 'sas_verify') {
            pairStatusText = 'Confirm that this 6-digit verification code matches the approving device.';
            emitVaultChanged();
          } else if (res.status === 'approved') {
            clearInterval(pollTimer);
            pollTimer = null;
            if (res.secretBundle?.providerKeys) {
              for (const [prov, keyVal] of Object.entries(res.secretBundle.providerKeys)) {
                if (keyVal) await adapter.custody.wrapSecret(prov, 'default', String(keyVal));
              }
            }
            activePairing = null;
            pairStatusText = 'Paired cleanly.';
            await linkExistingVault({
              accountId: res.accountId,
              deviceToken: res.deviceToken,
              vaultMasterKeyB64: res.secretBundle?.vaultMasterKeyB64,
            });
          }
        } catch (err) {
          pairStatusText = String(err?.message || err);
          clearInterval(pollTimer);
          pollTimer = null;
          emitVaultChanged();
        }
      }, 1000);
      return activePairing;
    }

    function assertPersistentTrustedSession() {
      if (adapter.mode === 'temporary') {
        const err = new Error('Temporary browser sessions cannot approve or revoke other devices.');
        err.status = 403;
        throw err;
      }
    }

    async function approvePairingCode(code) {
      assertPersistentTrustedSession();
      await credentialsReady;
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin || !currentToken || !parseValidatedMasterKeyBytes(masterKeyB64)) {
        const err = new Error('Connect or create a Vault first before approving another device.');
        approveStatusText = err.message;
        emitVaultChanged();
        throw err;
      }
      const pks = {};
      for (const prov of ['openai', 'anthropic', 'gemini', 'xai', 'deepseek', 'moonshot', 'ollama-cloud']) {
        const k = await adapter.custody.unwrapSecret(prov, 'default').catch(() => null);
        if (k) pks[prov] = k;
      }
      const parsedInput = vaultSync.parsePairingInput(code);
      if (parsedInput.pkCommit) {
        pendingSasApproval = null;
        const res = await vaultSync.approvePairing({
          storeOrigin: cfg.storeOrigin,
          deviceToken: currentToken,
          shortCode: code,
          secretBundle: { vaultMasterKeyB64: masterKeyB64, providerKeys: pks },
          fetchImpl: storeFetch,
          pairingCrypto,
        });
        approveStatusText = `Approved device (${res.account_id}).`;
        await refreshConnectedDevices().catch(() => {});
        emitVaultChanged();
        return { status: 'approved', ...res };
      }

      const sasSession = await vaultSync.beginPairingSas({
        storeOrigin: cfg.storeOrigin,
        deviceToken: currentToken,
        shortCode: code,
        fetchImpl: storeFetch,
        pairingCrypto,
      });
      pendingSasApproval = sasSession;
      approveStatusText = 'Confirm that this 6-digit verification code matches the other device.';
      emitVaultChanged();
      return {
        status: 'sas_pending',
        pair_id: sasSession.pairId,
        requester_label: sasSession.requesterLabel,
        sas_code: sasSession.sasCode,
      };
    }

    async function confirmPairingSas(pairId) {
      assertPersistentTrustedSession();
      await credentialsReady;
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin || !currentToken || !parseValidatedMasterKeyBytes(masterKeyB64)) {
        throw new Error('Connect a Vault first.');
      }
      if (!pendingSasApproval || (pairId && pendingSasApproval.pairId !== pairId)) {
        throw new Error('No matching pairing verification is waiting.');
      }
      const pks = {};
      for (const prov of ['openai', 'anthropic', 'gemini', 'xai', 'deepseek', 'moonshot', 'ollama-cloud']) {
        const k = await adapter.custody.unwrapSecret(prov, 'default').catch(() => null);
        if (k) pks[prov] = k;
      }
      const session = pendingSasApproval;
      pendingSasApproval = null;
      const res = await vaultSync.completePairingSas({
        storeOrigin: cfg.storeOrigin,
        deviceToken: currentToken,
        sasSession: session,
        secretBundle: { vaultMasterKeyB64: masterKeyB64, providerKeys: pks },
        fetchImpl: storeFetch,
        pairingCrypto,
      });
      approveStatusText = `Approved device (${res.account_id}).`;
      await refreshConnectedDevices().catch(() => {});
      emitVaultChanged();
      return res;
    }

    function cancelPairingSas() {
      pendingSasApproval = null;
      approveStatusText = '';
      emitVaultChanged();
    }

    async function revokeDevice(deviceId) {
      assertPersistentTrustedSession();
      await credentialsReady;
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin || !currentToken || !parseValidatedMasterKeyBytes(masterKeyB64)) {
        throw new Error('Connect a Vault before managing connected devices.');
      }
      await vaultSync.revokeDevice({
        storeOrigin: cfg.storeOrigin,
        deviceToken: currentToken,
        deviceId,
        fetchImpl: storeFetch,
      });
      await refreshConnectedDevices().catch(() => {});
      emitVaultChanged();
    }

    async function bootstrapDevVault() {
      const cfg = await configReady;
      if (cfg?.environment !== 'local-dev' || !isLoopbackOrigin(win.location)) {
        throw Object.assign(
          new Error('Dev vault bootstrap is only available in local-dev on loopback.'),
          { code: 'dev_only', status: 403 },
        );
      }
      const r = await fetch(`${cfg.storeOrigin}/_dev-bootstrap`, { method: 'POST' });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const creds = await r.json();
      await linkExistingVault({
        accountId: creds.accountId,
        deviceToken: creds.deviceToken,
        vaultMasterKeyB64: creds.vaultMasterKeyB64,
        skipMergePrompt: true,
      });
      await adapter.pushAllLocalDocumentsToVault?.();
      await syncNow();
      return buildStateSnapshot();
    }

    function setProviderKeySync(enabled) {
      providerKeySyncEnabled = Boolean(enabled);
      if (adapter.mode !== 'temporary') {
        localStorage.setItem('papyrus-web-pk-sync', String(providerKeySyncEnabled));
      }
      currentSync?.setProviderKeySyncEnabled(providerKeySyncEnabled);
      emitVaultChanged();
    }

    function switchStorageMode(nextMode) {
      try {
        sessionStorage.setItem('papyrus-web-session-mode', nextMode);
      } catch (_) {}
      win.location.reload();
    }

    function wipeBrowserStorage(store) {
      if (!store) return;
      try {
        if (typeof store.clear === 'function') {
          store.clear();
          return;
        }
        if (typeof store.length === 'number' && typeof store.key === 'function') {
          const keys = [];
          for (let i = 0; i < store.length; i += 1) {
            const k = store.key(i);
            if (typeof k === 'string') keys.push(k);
          }
          for (const k of keys) store.removeItem?.(k);
        }
      } catch (_) {}
    }

    async function clearLocalOpfsDirectory() {
      const storage = win?.navigator?.storage || (typeof navigator !== 'undefined' ? navigator.storage : null);
      if (!storage?.getDirectory) return;
      try {
        const rootDir = await storage.getDirectory();
        for await (const [name] of rootDir.entries()) {
          await rootDir.removeEntry(name, { recursive: true }).catch(() => {});
        }
      } catch (_) {}
    }

    async function signOutAndWipe() {
      if (pollTimer) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
      focusPollHandle?.stop?.();
      focusPollHandle = null;
      if (currentSync) {
        await currentSync.signOutAndWipe({
          custody: adapter.mode === 'temporary' ? adapter.custody : custody,
          coordinator,
          clearOpfs: clearLocalOpfsDirectory,
        });
      } else {
        await (adapter.mode === 'temporary' ? adapter.custody : custody)?.deleteAll?.().catch(() => {});
        if (coordinator && typeof coordinator.close === 'function') {
          await coordinator.close().catch(() => {});
        }
        await clearLocalOpfsDirectory();
      }
      await Promise.all([
        vaultCustody?.deleteSecret?.(VAULT_CUSTODY_SERVICE, 'account-id').catch(() => {}),
        vaultCustody?.deleteSecret?.(VAULT_CUSTODY_SERVICE, 'device-token').catch(() => {}),
        vaultCustody?.deleteSecret?.(VAULT_CUSTODY_SERVICE, 'master-key').catch(() => {}),
      ]);
      currentAccount = '';
      currentToken = '';
      masterKeyB64 = '';
      activePairing = null;
      connectedDevices = [];
      pendingLocalMerge = null;
      pairStatusText = '';
      approveStatusText = '';
      recoveryStatusText = '';
      pendingPreviewKey = '';
      clearLegacyStorageCredentials();
      wipeBrowserStorage(win.localStorage || (typeof localStorage !== 'undefined' ? localStorage : null));
      wipeBrowserStorage(win.sessionStorage || (typeof sessionStorage !== 'undefined' ? sessionStorage : null));
      updateBadge();
      emitVaultChanged();
      win.location.reload();
    }

    async function getState() {
      await credentialsReady;
      if (isLinked() && connectedDevices.length === 0) {
        await refreshConnectedDevices().catch(() => {});
      }
      return buildStateSnapshot();
    }

    async function unlockWithRecoveryCode(recoveryCode) {
      const cfg = (await getConfig()) || {};
      if (!cfg.storeOrigin || !vaultSync || typeof vaultSync.unlockWithRecoveryCode !== 'function') {
        const err = new Error('Store URL not configured in web-config.json.');
        recoveryStatusText = err.message;
        emitVaultChanged();
        throw err;
      }
      recoveryStatusText = '';
      try {
        const res = await vaultSync.unlockWithRecoveryCode({
          storeOrigin: cfg.storeOrigin,
          recoveryCode,
          label: navigator.userAgent.includes('Safari') && !navigator.userAgent.includes('Chrome') ? 'Safari Web' : 'Browser Web',
          fetchImpl: storeFetch,
          recoveryCrypto,
        });
        recoveryStatusText = 'Unlocked Vault with Recovery Code.';
        await linkExistingVault({
          accountId: res.accountId,
          deviceToken: res.deviceToken,
          vaultMasterKeyB64: res.vaultMasterKeyB64 || '',
        });
        return buildStateSnapshot();
      } catch (err) {
        recoveryStatusText = String(err?.message || err || 'Could not unlock Vault.');
        emitVaultChanged();
        throw err;
      }
    }

    const controller = {
      getState,
      syncNow,
      startPairingFlow,
      approvePairingCode,
      confirmPairingSas,
      cancelPairingSas,
      unlockWithRecoveryCode,
      revokeDevice,
      resolveLocalDrafts,
      setProviderKeySync,
      switchStorageMode,
      signOutAndWipe,
      bootstrapDevVault,
      openVaultSettings,
    };
    if (typeof adapter?.setWebVaultController === 'function') {
      adapter.setWebVaultController(controller);
    }

    function stripRetiredConnectHashIfPresent() {
      const rawHash = String(win.location?.hash || '');
      if (!/(?:^#|&)connect=/i.test(rawHash)) return false;
      try {
        win.history?.replaceState?.(null, '', `${win.location.pathname || '/'}${win.location.search || ''}`);
      } catch (_) {}
      pairStatusText = 'Direct link pairing has been retired. Pair this browser in Settings → Vault using an 8-character code or QR commitment.';
      emitVaultChanged();
      return false;
    }

    configReady.then(() => {
      emitVaultChanged();
    }).catch(() => {});

    credentialsReady
      .then(() => {
        stripRetiredConnectHashIfPresent();
        return activateSyncFromCredentials();
      })
      .catch((err) => {
        pairStatusText = String(err?.message || err);
        updateBadge();
        emitVaultChanged();
      });
    updateBadge();

    return {
      bar,
      statusPill: statusPillBtn,
      conflictBanner,
      syncNow,
      startPairingFlow,
      approvePairingCode,
      confirmPairingSas,
      cancelPairingSas,
      unlockWithRecoveryCode,
      revokeDevice,
      resolveLocalDrafts,
      signOutAndWipe,
      openVaultSettings,
      getState,
      setCredentials({ accountId, deviceToken, vaultMasterKeyB64, skipMergePrompt = false }) {
        return linkExistingVault({ accountId, deviceToken, vaultMasterKeyB64, skipMergePrompt });
      },
      destroy() {
        if (barObserver) barObserver.disconnect();
        if (pollTimer) clearInterval(pollTimer);
        focusPollHandle?.stop?.();
        focusPollHandle = null;
        if (currentSync) currentSync.destroy();
      },
    };
  }

  return { mount };
});
