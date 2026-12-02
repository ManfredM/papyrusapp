// REQ-PAP-362 / DET-PAP-355: approval enters the ordinary conversation only.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusParallelPassages = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';
  const own = (value, keys) => value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));
  const text = value => typeof value === 'string' && !!value.trim();
  const language = value => typeof value === 'string' && /^[a-z]{2,8}(?:-[a-z0-9]{1,8})*$/i.test(value)
    && !['und', 'zxx'].includes(value.split('-')[0].toLowerCase());
  const passage = value => own(value, ['anchor', 'parallel_key', 'lang', 'content_hash', 'excerpt'])
    && typeof value.anchor === 'string' && /^[0-9a-f]{16}$/.test(value.anchor) && text(value.parallel_key) && language(value.lang)
    && typeof value.content_hash === 'string' && /^[0-9a-f]{64}$/.test(value.content_hash)
    && typeof value.excerpt === 'string' && Array.from(value.excerpt).length <= 240;
  function validOffer(value) {
    if (!own(value, ['identity', 'document_id', 'expected_version', 'source', 'targets'])
      || !text(value.identity) || !text(value.document_id) || !text(value.expected_version)
      || !passage(value.source) || !Array.isArray(value.targets) || !value.targets.length) return false;
    const anchors = new Set([value.source.anchor]), languages = new Set([value.source.lang.toLowerCase()]);
    for (const target of value.targets) {
      if (!passage(target) || target.parallel_key !== value.source.parallel_key
        || anchors.has(target.anchor) || languages.has(target.lang.toLowerCase())) return false;
      anchors.add(target.anchor); languages.add(target.lang.toLowerCase());
    }
    return true;
  }
  function frozen(value) {
    if (value && typeof value === 'object') { Object.values(value).forEach(frozen); Object.freeze(value); }
    return value;
  }
  function captureOptions(offer, binding) {
    if (!validOffer(offer) || !binding || !text(binding.identityId) || !text(binding.documentId) || !text(binding.renderId)
      || offer.document_id !== binding.documentId || offer.expected_version !== binding.version
      || offer.source.anchor !== binding.anchor) return null;
    return frozen({ parallelReplacement: JSON.parse(JSON.stringify(offer)), expectedVersion: offer.expected_version,
      identityId: binding.identityId, documentId: binding.documentId, renderId: binding.renderId });
  }
  function sameView(a, b, version = true) {
    return !!a && !!b && a.identityId === b.identityId && a.documentId === b.documentId
      && a.renderId === b.renderId && (!version || a.version === b.version);
  }
  function admitted(options, binding) {
    return own(options, ['parallelReplacement', 'expectedVersion', 'identityId', 'documentId', 'renderId'])
      && validOffer(options.parallelReplacement) && binding?.mutable && binding.idle
      && sameView({ ...options, version: options.expectedVersion }, binding)
      && options.parallelReplacement.document_id === options.documentId
      && options.parallelReplacement.expected_version === options.expectedVersion;
  }
  function describe(offer, t, name = value => value) {
    return [t('parallelPassages.prompt'),
      t('parallelPassages.source', { language: name(offer.source.lang), excerpt: offer.source.excerpt }),
      ...offer.targets.map(target => t('parallelPassages.target', { language: name(target.lang), excerpt: target.excerpt }))].join('\n\n');
  }
  function createController(deps) {
    const queued = new Map();
    let running = null;
    const keyOf = value => JSON.stringify([value.identityId, value.documentId, value.renderId, value.anchor]);
    const current = binding => text(binding?.identityId) && text(binding.documentId) && text(binding.renderId) && text(binding.version)
      && sameView(binding, deps.snapshot()) && deps.snapshot()?.mutable && deps.snapshot()?.idle;
    const notice = (reason, binding) => { if (sameView(binding, deps.snapshot(), false)) deps.notice(reason); };
    const stale = binding => notice('stale', binding);
    const sameConversation = (a, b) => !!a && !!b && a.identityId === b.identityId && a.documentId === b.documentId
      && Number.isInteger(a.presentation) && a.presentation === b.presentation;
    async function process(key, initial) {
      // A flush may itself acknowledge newer typing. Only its latest saved
      // replacement is allowed to produce an offer, at that exact version.
      if (!await deps.settle()) { queued.delete(key); return; }
      const binding = queued.get(key) || initial;
      queued.delete(key);
      if (!current(binding)) { stale(binding); return; }
      const response = await deps.request(binding);
      if (queued.has(key)) return;
      if (!current(binding)) { stale(binding); return; }
      if (!own(response, ['offer', 'reason'])) throw new Error('invalid offer response');
      if (response.offer === null) {
        if (!['not_linked', 'ambiguous', 'unsupported'].includes(response.reason)) throw new Error('invalid offer reason');
        if (response.reason !== 'not_linked') notice(response.reason, binding);
        return;
      }
      const options = response.reason === null && captureOptions(response.offer, binding);
      if (!options) throw new Error('invalid captured offer');
      for (;;) {
        while (deps.hasModal()) {
          await deps.waitForModal();
          if (!current(binding) || queued.has(key)) { stale(binding); return; }
        }
        // Settle once more after a deferred dialog; new edits invalidate this
        // offer rather than quietly widening its token or target set.
        if (!await deps.settle()) return;
        if (!current(binding) || queued.has(key)) { stale(binding); return; }
        if (!deps.hasModal()) break;
      }
      deps.setEnabled(false);
      try {
        const approved = await deps.confirm(describe(options.parallelReplacement, deps.t, deps.languageName));
        if (!approved) return;
        if (!admitted(options, deps.snapshot()) || queued.has(key)) { stale(binding); return; }
        const outcome = await deps.send(deps.t('parallelPassages.instruction'), options);
        if (outcome?.completed === false && deps.installRetry && sameConversation(binding, deps.snapshot()))
          deps.installRetry(binding, () => retry(binding));
      } finally {
        const latest = deps.snapshot();
        if (sameView(binding, latest, false) && latest.mutable && latest.idle) deps.setEnabled(true);
      }
    }
    async function drain() {
      while (queued.size) {
        const [key, binding] = queued.entries().next().value;
        // Leave the entry available while settlement can supersede it.
        try { await process(key, binding); }
        catch (_) { queued.delete(key); notice('error', binding); }
      }
    }
    function consider(event) {
      if (!event || event.operation !== 'replace' || event.changed !== true || event.origin !== 'inline'
        || typeof event.anchor !== 'string' || !/^[0-9a-f]{16}$/.test(event.anchor) || !current(event)) return Promise.resolve();
      queued.set(keyOf(event), { ...event });
      if (!running) running = Promise.resolve().then(drain).finally(() => { running = null; });
      return running;
    }
    async function retry(previous) {
      let binding = deps.snapshot();
      if (!binding?.mutable || !binding.idle || !sameConversation(previous, binding)) { stale(previous); return; }
      if (!await deps.settle()) return;
      binding = deps.snapshot();
      if (!binding?.mutable || !binding.idle || !sameConversation(previous, binding)) { stale(previous); return; }
      return consider({ ...binding, anchor: previous.anchor, origin: 'inline', operation: 'replace', changed: true });
    }
    return { consider, retry, settled: () => running || Promise.resolve() };
  }
  return { validOffer, captureOptions, admitted, describe, createController };
});
