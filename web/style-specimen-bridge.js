/* Externalized CSP-clean readiness & scroll bridge for Style specimen iframe (REQ-PAP-447, DET-PAP-470). */
(function () {
  const cur = document.currentScript;
  const nonce = (cur && (cur.nonce || cur.getAttribute('nonce'))) || '';
  const comments = cur && cur.dataset && cur.dataset.comments === '1';
  let progress = 0;
  Promise.resolve(window.PapyrusStyleSpecimenRun && window.PapyrusStyleSpecimenRun())
    .then(() => parent.postMessage({ type: 'style-preview-ready', nonce, ok: true }, '*'))
    .catch(() => parent.postMessage({ type: 'style-preview-ready', nonce, ok: false }, '*'));
  function apply() {
    scrollTo(0, progress * Math.max(0, document.documentElement.scrollHeight - innerHeight));
  }
  addEventListener('message', (e) => {
    if (e.source !== parent || !e.data || e.data.type !== 'style-preview-progress' || !Number.isFinite(e.data.progress)) {
      return;
    }
    progress = Math.max(0, Math.min(1, e.data.progress));
    apply();
  });
  addEventListener('scroll', () => {
    const range = Math.max(0, document.documentElement.scrollHeight - innerHeight);
    if (!range || Math.abs(scrollY - progress * range) <= 1) return;
    progress = Math.max(0, Math.min(1, scrollY / range));
    parent.postMessage({ type: 'style-preview-scroll', progress }, '*');
  });
  if (comments) {
    addEventListener('keydown', (e) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      e.preventDefault();
      parent.postMessage({ type: 'style-preview-dismiss', nonce }, '*');
    });
  }
  addEventListener('resize', apply);
  if (document.body && typeof ResizeObserver === 'function') {
    new ResizeObserver(apply).observe(document.body);
  }
})();
