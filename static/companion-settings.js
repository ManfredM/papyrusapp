// REQ-PAP-280 / DET-PAP-275: owner-only UI state, independent of DOM anatomy.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.PapyrusCompanionSettings = api;
})(typeof globalThis === 'undefined' ? this : globalThis, function () {
  'use strict';
  const routes = Object.freeze(['models', 'default-style', 'shared-ai', 'preparation', 'usage', 'store', 'providers', 'api', 'plugins', 'connectivity', 'storage', 'vault', 'tools', 'ambient', 'appearance', 'language', 'introduction', 'licenses']);
  function create({ api, render, now = () => Date.now(), schedule = setTimeout, cancel = clearTimeout, copy = {} }) {
    let state = { page: 'api', started: false, devices: [], pairing: null, busy: false, feedback: null, usage: null, tools: null, speech: null, speechError: null };
    let visible = false, epoch = 0, timer = null, tail = Promise.resolve(), rendered = null;
    const say = (key, fallback) => copy[key] || fallback;
    const emit = () => {
      const signature = JSON.stringify(state);
      if (visible && signature !== rendered) { rendered = signature; render({ ...state, devices: state.devices.map(d => ({ ...d })) }); }
    };
    const queue = (work) => { const task = tail.then(work, work); tail = task.catch(() => {}); return task; };
    const fail = (error) => { state.feedback = { kind: 'error', text: error.message || String(error) }; };
    function samePreparation(current, next) {
      const presented = value => JSON.stringify(value, (key, field) => key === 'sequence' ? undefined : field);
      return Boolean(current && next) && presented(current) === presented(next);
    }
    function stopTimer() { if (timer != null) cancel(timer); timer = null; }
    function poll() {
      stopTimer();
      if (!visible) return;
      timer = schedule(() => { timer = null; refresh(); }, 2000);
    }
    function status(value) {
      if (!value || typeof value.started !== 'boolean' || typeof value.pairing_active !== 'boolean' || !Array.isArray(value.devices)) throw new Error(say('invalidStatus', 'Invalid companion status'));
      const devices = value.devices.map(d => {
        if (!d || typeof d.fingerprint !== 'string' || !d.fingerprint || typeof d.name !== 'string' || !d.name || !Number.isSafeInteger(d.paired_at) || !Number.isSafeInteger(d.last_used) || d.paired_at < 0 || d.last_used < 0) throw new Error(say('invalidStatus', 'Invalid companion status'));
        // Explicit public projection: never copy unrecognized/secret fields.
        return {
          fingerprint: d.fingerprint,
          name: d.name,
          paired_at: d.paired_at,
          last_used: d.last_used,
          ...(typeof d.access_key === 'string' && d.access_key ? { access_key: d.access_key } : {}),
        };
      });
      if (new Set(devices.map(d => d.fingerprint)).size !== devices.length) throw new Error(say('invalidStatus', 'Invalid companion status'));
      state.started = value.started; state.devices = devices;
      if (state.pairing && (!value.pairing_active || state.pairing.expires_at * 1000 <= now())) {
        const expired = state.pairing.expires_at * 1000 <= now();
        state.pairing = null;
        state.feedback = { kind: expired ? 'info' : 'success', text: expired ? say('expired', 'QR code expired. Show a new code to pair.') : say('consumed', 'Pairing code is no longer active. Check the paired devices below.') };
      }
    }
    async function refresh() {
      const current = epoch;
      if (!visible || state.busy) { poll(); return; }
      try {
        if (state.page === 'models' || state.page === 'default-style' || state.page === 'providers') { emit(); return; }
        if (state.page === 'preparation') {
          const value = await api('/library/preparation');
          if (!visible || epoch !== current || state.busy) return;
          // Issue #1148: the status sequence is server bookkeeping that grows on
          // every poll. A response that differs only there keeps the current
          // state, so Settings does not rebuild (and flicker) every two seconds.
          if (!samePreparation(state.preparation, value)) state.preparation = value;
          emit(); return;
        }
        // REQ-PAP-364 / DET-PAP-358 (issue #1092).
        if (state.page === 'ambient') {
          const value = await api('/ambient/settings');
          if (!visible || epoch !== current || state.busy) return;
          state.ambient = value; emit(); return;
        }
        if (state.page === 'tools') {
          const settings = await api('/settings/tools');
          if (!visible || epoch !== current || state.busy) return;
          state.tools = toolSettings(settings); emit(); return;
        }
        const value = await api('/companion');
        if (!visible || epoch !== current || state.busy) return;
        status(value);
        if (state.page === 'usage') {
          state.usage = await api('/usage');
        }
        emit();
      }
      catch (error) { if (visible && epoch === current) { fail(error); emit(); } }
      finally { if (visible && epoch === current) poll(); }
    }
    async function mutate(operation, apply) {
      if (!visible || state.busy) return;
      const current = ++epoch; stopTimer(); state.busy = true; state.feedback = null; emit();
      try {
        const result = await queue(operation);
        if (!visible || epoch !== current) return;
        apply(result);
      } catch (error) { if (visible && epoch === current) fail(error); }
      finally { if (visible && epoch === current) { state.busy = false; emit(); await refresh(); } }
    }
    // Issue #1598: Library preparation progress is live. A status kept from an
    // earlier visit may no longer be true (a change made since is still being
    // summarized), so the page shows Loading until the fresh status arrives.
    function forgetLiveStatus(page) { if (page === 'preparation') state.preparation = null; }
    function open(page = state.page) {
      if (!routes.includes(page)) throw new Error('Unknown Settings destination');
      epoch += 1; visible = true; rendered = null; state = { ...state, page, busy: false, pairing: null, feedback: null };
      forgetLiveStatus(page);
      emit(); return refresh();
    }
    async function close() {
      epoch += 1; stopTimer(); state.pairing = null; state.busy = true;
      state.feedback = { kind: 'info', text: say('closing', 'Cancelling outstanding pairing…') }; emit(); visible = false;
      // The DELETE follows any pending POST, even if its response arrives after close.
      // Rejection remains observable to the caller; expiry is the independent server bound.
      try { return await queue(() => api('/companion/pair', { method: 'DELETE', keepalive: true })); }
      catch (error) { visible = true; state.busy = false; fail(error); emit(); poll(); throw error; }
    }
    async function navigate(page) {
      if (!routes.includes(page)) throw new Error('Unknown Settings destination');
      const hadPairing = state.pairing != null || state.busy;
      epoch += 1; state.page = page; state.pairing = null; state.busy = false; state.feedback = null;
      forgetLiveStatus(page); emit();
      if (hadPairing) {
        try { await queue(() => api('/companion/pair', { method: 'DELETE' })); }
        catch (error) { if (visible) { fail(error); emit(); } }
      }
      if (visible) return refresh();
    }
    function toolSettings(value) {
      const search = value && value.library_search;
      if (!search || typeof search.enabled !== 'boolean' || !['active', 'all'].includes(search.default_scope)) throw new Error(say('invalidTools', 'Invalid tool settings response'));
      const rawIllust = value.illustrations === undefined ? { enabled: null, provider: 'gemini' } : value.illustrations;
      if (!rawIllust || typeof rawIllust !== 'object') throw new Error(say('invalidTools', 'Invalid tool settings response'));
      const illustEnabled = rawIllust.enabled === undefined ? null : rawIllust.enabled;
      const illustProvider = rawIllust.provider === undefined ? 'gemini' : rawIllust.provider;
      if ((illustEnabled !== null && typeof illustEnabled !== 'boolean') || !['gemini', 'local'].includes(illustProvider)) {
        throw new Error(say('invalidTools', 'Invalid tool settings response'));
      }
      const rawUploads = value.cloud_uploads === undefined ? { auto_approve: true } : value.cloud_uploads;
      if (!rawUploads || typeof rawUploads !== 'object' || Array.isArray(rawUploads)) throw new Error(say('invalidTools', 'Invalid tool settings response'));
      const autoApprove = rawUploads.auto_approve === undefined ? true : rawUploads.auto_approve;
      if (typeof autoApprove !== 'boolean') throw new Error(say('invalidTools', 'Invalid tool settings response'));
      return {
        library_search: { enabled: search.enabled, default_scope: search.default_scope },
        illustrations: { enabled: illustEnabled, provider: illustProvider },
        cloud_uploads: { auto_approve: autoApprove },
      };
    }
    const setLibrarySearch = patch => {
      if (!state.tools) return Promise.reject(new Error(say('toolsLoading', 'Loading tool settings…')));
      const candidate = toolSettings({
        library_search: { ...state.tools.library_search, ...patch },
        illustrations: state.tools.illustrations,
        cloud_uploads: state.tools.cloud_uploads,
      });
      return mutate(() => api('/settings/tools', { method: 'PUT', body: JSON.stringify(candidate) }), value => { state.tools = toolSettings(value); });
    };
    const setIllustrations = patch => {
      if (!state.tools) return Promise.reject(new Error(say('toolsLoading', 'Loading tool settings…')));
      const next = { ...state.tools.illustrations, ...patch };
      if (state.tools.illustrations.enabled === null && Object.hasOwn(patch, 'provider') && !Object.hasOwn(patch, 'enabled')) {
        next.enabled = true;
      }
      const candidate = toolSettings({
        library_search: state.tools.library_search,
        illustrations: next,
        cloud_uploads: state.tools.cloud_uploads,
      });
      return mutate(() => api('/settings/tools', { method: 'PUT', body: JSON.stringify(candidate) }), value => { state.tools = toolSettings(value); });
    };
    const setCloudUploads = patch => {
      if (!state.tools) return Promise.reject(new Error(say('toolsLoading', 'Loading tool settings…')));
      const candidate = toolSettings({
        library_search: state.tools.library_search,
        illustrations: state.tools.illustrations,
        cloud_uploads: { ...(state.tools.cloud_uploads || { auto_approve: true }), ...patch },
      });
      return mutate(() => api('/settings/tools', { method: 'PUT', body: JSON.stringify(candidate) }), value => { state.tools = toolSettings(value); });
    };
    const pair = () => mutate(() => api('/companion/pair', { method: 'POST' }), value => {
      // qrcode's SVG renderer includes an XML declaration. This is an image
      // envelope check, not an HTML sanitizer: the view must use an img resource.
      if (!value || typeof value.svg !== 'string' || value.svg.length > 1024 * 1024 ||
          !/^\s*(?:<\?xml\s[^?]*\?>\s*)?<svg(?=[\s/>])/.test(value.svg) ||
          !Number.isSafeInteger(value.expires_at) || value.expires_at * 1000 <= now()) throw new Error(say('invalidQr', 'Invalid pairing QR response'));
      state.started = true;
      state.pairing = {
        svg: value.svg,
        expires_at: value.expires_at,
        ...(typeof value.access_key === 'string' && value.access_key ? { access_key: value.access_key } : {}),
      };
    });
    const cancelPairing = () => mutate(() => api('/companion/pair', { method: 'DELETE' }), () => {
      state.pairing = null; state.feedback = { kind: 'info', text: say('cancelled', 'Pairing cancelled.') };
    });
    const disconnect = fingerprint => {
      if (!state.devices.some(d => d.fingerprint === fingerprint)) return Promise.reject(new Error(say('unknownDevice', 'This device is no longer paired')));
      return mutate(() => api('/companion/devices/' + encodeURIComponent(fingerprint), { method: 'DELETE' }), () => {
        state.devices = state.devices.filter(d => d.fingerprint !== fingerprint);
        state.feedback = { kind: 'success', text: say('disconnected', 'iPhone disconnected. A fresh QR scan is required to connect it again.') };
      });
    };
    // REQ-PAP-355 / issue #1009: a summary settings change sends only its own
    // fields (the server merges them into the saved settings), and a change
    // made while another is saving waits its turn instead of being dropped.
    let preparationTail = Promise.resolve();
    const preparationTurn = (operation) => {
      const task = preparationTail.then(() => mutate(operation, value => { state.preparation = value; }));
      preparationTail = task.catch(() => {});
      return task;
    };
    const setPreparation = patch => {
      if (!state.preparation?.status.configuration) return Promise.reject(new Error(say('toolsLoading','Loading settings…')));
      return preparationTurn(() => api('/library/preparation', { method: 'PATCH', body: JSON.stringify(patch) }));
    };
    const retryPreparation = () => preparationTurn(() => api('/library/preparation/retry', { method: 'POST' }));
    // REQ-PAP-364 / DET-PAP-358: ambient changes send only their own fields and
    // wait their turn; the server validates and returns the saved settings.
    let ambientTail = Promise.resolve();
    const setAmbient = patch => {
      if (!state.ambient) return Promise.reject(new Error(say('toolsLoading','Loading settings…')));
      const task = ambientTail.then(() => mutate(() => api('/ambient/settings', { method: 'PATCH', body: JSON.stringify(patch) }), value => { state.ambient = value; }));
      ambientTail = task.catch(() => {});
      return task;
    };
    let speechTail = Promise.resolve();
    const setSpeechModel = model => {
      if (!visible) return Promise.resolve();
      const task = speechTail.then(async () => {
        const current = epoch;
        state.busy = true;
        state.speechError = null;
        emit();
        try {
          const value = await queue(() => api('/dictation/model', { method: 'PUT', body: JSON.stringify({ model }) }));
          if (visible && epoch === current && value && typeof value.state === 'string') {
            state.speech = value;
          }
          return value;
        } catch (error) {
          if (visible && epoch === current) {
            state.speechError = (error && error.message) || say('speechSwitchFailed', 'Could not switch the speech model.');
          }
          throw error;
        } finally {
          if (visible && epoch === current) {
            state.busy = false;
            emit();
          }
        }
      });
      speechTail = task.catch(() => {});
      return task;
    };
    return { open, close, navigate, refresh, setSpeechModel, setPreparation, retryPreparation, setAmbient, setLibrarySearch, setIllustrations, setCloudUploads, pair, cancelPairing, disconnect, snapshot: () => ({ ...state, devices: state.devices.map(d => ({ ...d })) }) };
  }
  return Object.freeze({ create, routes });
});
