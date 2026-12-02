(function () {
  var bootAttribute = 'data-papyrus-state-booting';
  var root = document.documentElement;
  var bootStyle = document.createElement('style');
  bootStyle.setAttribute('data-papyrus-state-boot', '');
  bootStyle.textContent = 'html[' + bootAttribute + '] body{display:none!important}';
  document.head.appendChild(bootStyle);
  function ready() { root.removeAttribute(bootAttribute); }
  if (document.readyState === 'loading') {
    root.setAttribute(bootAttribute, '');
    document.addEventListener('DOMContentLoaded', ready, { once: true });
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
    return Promise.resolve({ saved: false, reason: 'no-editor' });
  }

  function set(path, next) {
    return mutate('set', path, next, arguments.length > 1);
  }

  function del(path) {
    return mutate('delete', path, null, true);
  }

  // REQ-PAP-405 / DET-PAP-409 (issue #1533): outside Papyrus there is no
  // conversation to send to; the page learns that instead of throwing.
  function send(text) {
    var reason = typeof text !== 'string' || !text.trim() ? 'invalid-text' : 'no-editor';
    var error = new Error(reason);
    error.reason = reason;
    return Promise.reject(error);
  }

  window.papyrus = window.papyrus || {};
  window.papyrus.state = { get: get, set: set, delete: del };
  window.papyrus.chat = { send: send };
})();
