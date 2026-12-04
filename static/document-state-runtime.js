(function () {
  var bootAttribute = 'data-papyrus-state-booting';
  var root = document.documentElement;
  var bootStyle = document.createElement('style');
  bootStyle.setAttribute('data-papyrus-state-boot', '');
  bootStyle.textContent = 'html[' + bootAttribute + '] body{display:none!important}';
  document.head.appendChild(bootStyle);
  function ready() { root.removeAttribute(bootAttribute); }
  var domReady = document.readyState !== 'loading';
  var DEBOUNCE_MS = 600;
  var pendingOps = [];
  var pendingResolvers = {};
  var debounceTimer = null;
  var nextSeq = 1;
  var installed = false;
  var inFlightFlushes = [];
  var bridge = (typeof window !== 'undefined' && window.webkit && window.webkit.messageHandlers
    && window.webkit.messageHandlers.papyrusState
    && typeof window.webkit.messageHandlers.papyrusState.postMessage === 'function')
    ? window.webkit.messageHandlers.papyrusState
    : null;
  function chatHandler() {
    return (typeof window !== 'undefined' && window.webkit && window.webkit.messageHandlers
      && window.webkit.messageHandlers.papyrusChat
      && typeof window.webkit.messageHandlers.papyrusChat.postMessage === 'function')
      ? window.webkit.messageHandlers.papyrusChat
      : null;
  }

  if (!domReady) {
    root.setAttribute(bootAttribute, '');
    document.addEventListener('DOMContentLoaded', function () {
      domReady = true;
      ready();
    }, { once: true });
  }

  if (window.papyrus && window.papyrus.state) return;

  var loaded = false;
  var value = {};

  function copy(candidate) {
    try { return JSON.parse(JSON.stringify(candidate)); }
    catch (error) { return {}; }
  }

  function load() {
    if (loaded) return;
    loaded = true;
    var node = document.querySelector('script[data-papyrus-state]');
    if (!node) return;
    try {
      var parsed = JSON.parse(node.textContent || '{}');
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) value = parsed;
    } catch (error) {
      value = {};
    }
  }

  function get() {
    load();
    return copy(value);
  }

  function pathOf(candidate) {
    var path = typeof candidate === 'string'
      ? [candidate]
      : (Array.isArray(candidate) ? candidate.slice() : null);
    if (!path || !path.length) return null;
    for (var index = 0; index < path.length; index += 1) {
      if (typeof path[index] !== 'string' || !path[index]) return null;
    }
    return path;
  }

  function jsonValue(candidate) {
    try {
      var encoded = JSON.stringify(candidate);
      if (typeof encoded !== 'string') return null;
      return { value: JSON.parse(encoded) };
    } catch (error) {
      return null;
    }
  }

  function apply(operation, path, next) {
    var target = value;
    for (var index = 0; index < path.length - 1; index += 1) {
      if (!target || typeof target !== 'object' || Array.isArray(target)) {
        return 'state path cannot traverse a non-object value';
      }
      var key = path[index];
      if (!Object.prototype.hasOwnProperty.call(target, key)) {
        if (operation === 'delete') return '';
        Object.defineProperty(target, key, {
          value: {}, writable: true, enumerable: true, configurable: true,
        });
      }
      else if (!target[key] || typeof target[key] !== 'object' || Array.isArray(target[key])) {
        return 'state path cannot traverse a non-object value';
      }
      target = target[key];
    }
    if (!target || typeof target !== 'object' || Array.isArray(target)) {
      return 'state path cannot traverse a non-object value';
    }
    if (operation === 'set') {
      Object.defineProperty(target, path[path.length - 1], {
        value: next, writable: true, enumerable: true, configurable: true,
      });
    }
    else delete target[path[path.length - 1]];
    return '';
  }

  function flushBridge() {
    if (debounceTimer !== null) {
      clearTimeout(debounceTimer);
      debounceTimer = null;
    }
    if (!pendingOps.length) return Promise.resolve(true);
    var ops = pendingOps;
    var resolvers = pendingResolvers;
    pendingOps = [];
    pendingResolvers = {};

    function resolveAllRefused() {
      for (var i = 0; i < ops.length; i++) {
        var r = resolvers[ops[i].seq];
        if (r) r({ saved: false, reason: 'refused' });
      }
      return false;
    }

    if (!bridge) {
      return Promise.resolve(resolveAllRefused());
    }

    var replyPromise;
    try {
      replyPromise = bridge.postMessage({ operations: ops });
    } catch (_) {
      return Promise.resolve(resolveAllRefused());
    }

    var batchPromise = Promise.resolve(replyPromise).then(
      function (reply) {
        if (!reply || typeof reply !== 'object' || !Array.isArray(reply.results)) {
          return resolveAllRefused();
        }
        var bySeq = {};
        for (var i = 0; i < reply.results.length; i++) {
          var item = reply.results[i];
          if (item && typeof item.seq === 'number' && !Object.prototype.hasOwnProperty.call(bySeq, item.seq)) {
            bySeq[item.seq] = item;
          }
        }
        var allSaved = true;
        for (var j = 0; j < ops.length; j++) {
          var seq = ops[j].seq;
          var resolve = resolvers[seq];
          var entry = Object.prototype.hasOwnProperty.call(bySeq, seq) ? bySeq[seq] : null;
          if (entry && entry.saved === true) {
            if (resolve) resolve({ saved: true });
          } else if (entry && entry.saved === false) {
            allSaved = false;
            if (resolve) {
              resolve({
                saved: false,
                reason: typeof entry.reason === 'string' && entry.reason ? entry.reason : 'refused',
              });
            }
          } else {
            allSaved = false;
            if (resolve) resolve({ saved: false, reason: 'refused' });
          }
        }
        return allSaved;
      },
      function () {
        return resolveAllRefused();
      }
    );
    var tracked = batchPromise.then(
      function (ok) {
        var idx = inFlightFlushes.indexOf(tracked);
        if (idx !== -1) inFlightFlushes.splice(idx, 1);
        return ok;
      },
      function () {
        var idx = inFlightFlushes.indexOf(tracked);
        if (idx !== -1) inFlightFlushes.splice(idx, 1);
        return false;
      }
    );
    inFlightFlushes.push(tracked);
    return tracked;
  }

  function flushAllPendingState() {
    var batches = [];
    if (pendingOps.length) batches.push(flushBridge());
    for (var i = 0; i < inFlightFlushes.length; i++) {
      if (batches.indexOf(inFlightFlushes[i]) === -1) batches.push(inFlightFlushes[i]);
    }
    if (!batches.length) return Promise.resolve(true);
    return Promise.all(batches).then(function (outcomes) {
      for (var k = 0; k < outcomes.length; k++) {
        if (!outcomes[k]) return false;
      }
      if (pendingOps.length || inFlightFlushes.length) {
        return flushAllPendingState();
      }
      return true;
    });
  }

  if (bridge && typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    window.addEventListener('pagehide', flushBridge);
  }

  function enqueueBridge(entry) {
    var seq = nextSeq++;
    entry.seq = seq;
    pendingOps.push(entry);
    return new Promise(function (resolve) {
      pendingResolvers[seq] = resolve;
      if (debounceTimer !== null) clearTimeout(debounceTimer);
      debounceTimer = setTimeout(flushBridge, DEBOUNCE_MS);
    });
  }

  function install(payload) {
    if (installed) return false;
    installed = true;
    if (window.papyrus && window.papyrus.state) delete window.papyrus.state.install;
    loaded = true;
    value = {};

    var base = payload && payload.base !== undefined ? payload.base : null;
    if (typeof base === 'string') {
      try { base = JSON.parse(base); }
      catch (_) { base = null; }
    }
    if (base && typeof base === 'object' && !Array.isArray(base)) {
      var clonedBase = jsonValue(base);
      if (clonedBase && clonedBase.value && typeof clonedBase.value === 'object' && !Array.isArray(clonedBase.value)) {
        value = clonedBase.value;
      }
    }

    var overlay = payload && Array.isArray(payload.overlay) ? payload.overlay : [];
    for (var k = 0; k < overlay.length; k++) {
      var item = overlay[k];
      if (!item || (item.op !== 'set' && item.op !== 'delete')) continue;
      var p = pathOf(item.path);
      if (!p) continue;
      if (item.op === 'delete') {
        apply('delete', p);
      } else if (Object.prototype.hasOwnProperty.call(item, 'value')) {
        var clonedVal = jsonValue(item.value);
        if (clonedVal) apply('set', p, clonedVal.value);
      }
    }
    return true;
  }

  function mutate(operation, candidate, next, hasValue) {
    load();
    var path = pathOf(candidate);
    if (!path) return Promise.resolve({ saved: false, reason: 'state path must be a non-empty key or key array' });
    if (operation === 'set') {
      var cloned = hasValue ? jsonValue(next) : null;
      if (!cloned) return Promise.resolve({ saved: false, reason: 'state value must be JSON-serializable' });
      next = cloned.value;
    }
    var reason = apply(operation, path, next);
    if (reason) return Promise.resolve({ saved: false, reason: reason });
    if (!bridge) return Promise.resolve({ saved: false, reason: 'no-editor' });
    if (!domReady) return Promise.resolve({ saved: false, reason: 'initialization' });
    var entry = operation === 'set'
      ? { op: 'set', path: path.slice(), value: next }
      : { op: 'delete', path: path.slice() };
    return enqueueBridge(entry);
  }

  function set(path, next) {
    return mutate('set', path, next, arguments.length > 1);
  }

  function del(path) {
    return mutate('delete', path, null, true);
  }

  // REQ-PAP-405 / REQ-PAP-450 / DET-PAP-474 (issue #1740): validate input, check
  // narrow `papyrusChat` capability and user activation, flush pending `papyrus.state`
  // writes first, and propagate exact named rejection reasons.
  function chatError(reason) {
    var error = new Error(reason);
    error.reason = reason;
    return error;
  }

  function send(text) {
    if (typeof text !== 'string' || !text.trim()) {
      return Promise.reject(chatError('invalid-text'));
    }
    var chatBridge = chatHandler();
    if (!chatBridge) {
      return Promise.reject(chatError('no-editor'));
    }
    var userActivation = typeof navigator !== 'undefined' ? navigator.userActivation : null;
    if (!userActivation || userActivation.isActive !== true) {
      return Promise.reject(chatError('no-user-gesture'));
    }
    return flushAllPendingState().then(function (allSaved) {
      if (!allSaved) {
        return Promise.reject(chatError('not-sent'));
      }
      var chatPromise;
      try {
        chatPromise = chatBridge.postMessage({ text: text });
      } catch (_) {
        return Promise.reject(chatError('not-sent'));
      }
      return Promise.resolve(chatPromise).then(
        function (reply) {
          if (reply && reply.sent === true) return undefined;
          var reason = reply && typeof reply.reason === 'string' && reply.reason
            ? reply.reason
            : 'not-sent';
          return Promise.reject(chatError(reason));
        },
        function () {
          return Promise.reject(chatError('not-sent'));
        }
      );
    });
  }

  window.papyrus = window.papyrus || {};
  var stateApi = { get: get, set: set, delete: del };
  if (bridge) stateApi.install = install;
  window.papyrus.state = stateApi;
  window.papyrus.chat = { send: send };
})();
