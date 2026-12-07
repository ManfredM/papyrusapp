/* In-frame opaque-origin script runner for #canvas and sandboxed script frames (REQ-PAP-447, DET-PAP-470). */
(function () {
  const bufferedMessages = [];
  let flushing = false;
  const captureHandler = (event) => {
    if (flushing) return;
    event.stopImmediatePropagation();
    bufferedMessages.push({ data: event.data, origin: event.origin, source: event.source });
  };
  window.addEventListener('message', captureHandler, true);

  let domReady = document.readyState !== 'loading';
  let pageLoaded = document.readyState === 'complete';
  const origWinAdd = window.addEventListener.bind(window);
  const origDocAdd = document.addEventListener.bind(document);
  origDocAdd('DOMContentLoaded', () => { domReady = true; }, { once: true });
  origWinAdd('load', () => { pageLoaded = true; }, { once: true });

  const deferredDomListeners = [];
  const deferredLoadListeners = [];
  let interceptingLifecycle = true;

  document.addEventListener = function (type, listener, options) {
    if (interceptingLifecycle && type === 'DOMContentLoaded' && domReady && typeof listener === 'function') {
      deferredDomListeners.push(listener);
      return;
    }
    return origDocAdd(type, listener, options);
  };

  window.addEventListener = function (type, listener, options) {
    if (interceptingLifecycle && type === 'load' && pageLoaded && typeof listener === 'function') {
      deferredLoadListeners.push(listener);
      return;
    }
    return origWinAdd(type, listener, options);
  };

  const nodes = Array.from(document.querySelectorAll('script[type="application/x-papyrus-script"]'));
  function finish() {
    interceptingLifecycle = false;
    document.addEventListener = origDocAdd;
    window.addEventListener = origWinAdd;
    window.removeEventListener('message', captureHandler, true);
    flushing = true;
    for (const msg of bufferedMessages.splice(0)) {
      try {
        window.dispatchEvent(new MessageEvent('message', {
          data: msg.data,
          origin: msg.origin,
          source: msg.source,
        }));
      } catch (_) {}
    }
    flushing = false;
    for (const fn of deferredDomListeners.splice(0)) {
      try { fn.call(document, new Event('DOMContentLoaded')); } catch (_) {}
    }
    for (const fn of deferredLoadListeners.splice(0)) {
      try { fn.call(window, new Event('load')); } catch (_) {}
    }
    try { window.dispatchEvent(new Event('papyrus:scripts-ready')); } catch (_) {}
  }

  function runNext(index) {
    if (index >= nodes.length) {
      finish();
      return;
    }
    const placeholder = nodes[index];
    const script = document.createElement('script');
    for (const attr of Array.from(placeholder.attributes)) {
      if (attr.name === 'type' || attr.name === 'data-papyrus-module' || attr.name === 'data-papyrus-src') continue;
      script.setAttribute(attr.name, attr.value);
    }
    if (placeholder.dataset && placeholder.dataset.papyrusModule === '1') {
      script.type = 'module';
    }
    const extSrc = placeholder.getAttribute('data-papyrus-src');
    let blobUrl = null;
    if (extSrc) {
      script.src = extSrc;
    } else {
      blobUrl = URL.createObjectURL(
        new Blob([placeholder.textContent || ''], { type: 'application/javascript' }),
      );
      script.src = blobUrl;
    }
    let advanced = false;
    const next = () => {
      if (advanced) return;
      advanced = true;
      if (blobUrl) URL.revokeObjectURL(blobUrl);
      runNext(index + 1);
    };
    script.onload = next;
    script.onerror = next;
    placeholder.replaceWith(script);
  }

  runNext(0);
})();
