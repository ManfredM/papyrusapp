/* Externalized CSP-clean boot script for Style preview wrapper iframe (REQ-PAP-447, DET-PAP-470). */
(function () {
  const cfgEl = document.getElementById('style-host-config');
  if (!cfgEl) return;
  const config = JSON.parse(cfgEl.textContent);
  cfgEl.remove();
  const child = document.createElement('iframe');
  child.title = 'Style specimen';
  child.setAttribute('sandbox', 'allow-scripts');
  child.style.colorScheme = 'only ' + config.appearance;
  const incoming = new Set([
    'style-preview-progress',
    'papyrus-comments-enabled',
    'papyrus-composer-enabled',
    'papyrus-open-comment',
    'style-comment-mode',
    'style-comment-result',
  ]);
  const outgoing = new Set([
    'style-preview-scroll',
    'style-preview-dismiss',
    'style-selection',
    'style-selection-open',
    'style-preview-ready',
  ]);
  const queued = new Map();
  let ready = false;
  let loaded = false;
  let readyMessage = null;
  addEventListener('load', () => {
    loaded = true;
    if (readyMessage) parent.postMessage(readyMessage, '*');
  });
  const bounded = (data) => {
    try {
      return data && typeof data === 'object' && new TextEncoder().encode(JSON.stringify(data)).byteLength <= 65536;
    } catch {
      return false;
    }
  };
  addEventListener('message', (event) => {
    const data = event.data;
    if (!bounded(data)) return;
    if (event.source === parent && incoming.has(data.type)) {
      if (ready) child.contentWindow.postMessage(data, '*');
      else queued.set(data.type, data);
      return;
    }
    if (event.source !== child.contentWindow || !outgoing.has(data.type)) return;
    if (data.type === 'style-preview-ready') {
      if (data.nonce !== config.nonce) return;
      readyMessage = data;
      ready = true;
      for (const message of queued.values()) child.contentWindow.postMessage(message, '*');
      queued.clear();
      if (config.expanded && document.hasFocus()) child.focus();
      if (loaded) parent.postMessage(data, '*');
      return;
    }
    if (data.type === 'style-selection') {
      const record = data.record;
      const e = record && record.evidence;
      const r = e && e.bounds;
      if (
        typeof (record && record.target) !== 'string' ||
        !Array.isArray(e && e.anchorPath) ||
        e.anchorPath.length > 64 ||
        typeof e.quotedText !== 'string' ||
        !r ||
        ![r.x, r.y, r.width, r.height].every(Number.isFinite) ||
        r.width < 0 ||
        r.height < 0
      ) {
        return;
      }
      if (window.PapyrusCommentSelection && typeof window.PapyrusCommentSelection.offer === 'function') {
        window.PapyrusCommentSelection.offer(record);
      }
      return;
    }
    if (data.type === 'style-selection-open') {
      if (window.PapyrusCommentSelection && typeof window.PapyrusCommentSelection.open === 'function') {
        window.PapyrusCommentSelection.open();
      }
      return;
    }
    parent.postMessage(data, '*');
  });
  addEventListener('focus', () => {
    if (config.expanded && ready && document.activeElement === document.body) child.focus();
  });
  addEventListener('keydown', (e) => {
    if (config.expanded && e.key === 'Escape' && !e.defaultPrevented) {
      e.preventDefault();
      parent.postMessage({ type: 'style-preview-dismiss', nonce: config.nonce }, '*');
    }
  });
  addEventListener('papyrus-selection-lock', (event) => {
    const path = event.detail;
    if (path !== null && (!Array.isArray(path) || path.length > 64 || !path.every((n) => Number.isInteger(n) && n >= 0))) {
      return;
    }
    child.contentWindow.postMessage({ type: 'style-selection-lock', anchorPath: path }, '*');
  });
  child.srcdoc = config.html;
  document.body.append(child);
})();
