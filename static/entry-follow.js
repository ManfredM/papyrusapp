// REQ-PAP-432 / DET-PAP-445 (issue #1739): follow companion entry writes
// without losing the desktop editor's own pending edits or reading position.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusEntryFollow = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function create({
    fetchToken,
    flushLocalWrites,
    isBusy,
    waitUntilIdle,
    currentDocument,
    reloadMutable,
    reloadReceived,
    renderPreservingView,
    isStaleError,
  }) {
    const baselines = new Map();
    const activeSyncs = new Map();

    async function readToken(documentId) {
      try {
        const result = await fetchToken(documentId);
        return result && typeof result.token === 'string' && result.token ? result.token : null;
      } catch (_) {
        return null;
      }
    }

    async function applyFollow(documentId, targetToken) {
      if (typeof flushLocalWrites === 'function') {
        await flushLocalWrites(documentId);
      }
      const afterFlush = currentDocument();
      if (!afterFlush || afterFlush.id !== documentId) return { status: 'aborted' };

      if (typeof isBusy === 'function' && isBusy(documentId)) {
        const settled = typeof waitUntilIdle === 'function'
          ? await waitUntilIdle(documentId)
          : null;
        const afterWait = currentDocument();
        if (!afterWait || afterWait.id !== documentId) return { status: 'aborted' };
        if (settled && settled.rerendered === true) {
          baselines.set(documentId, targetToken);
          return { status: 'followed', rerendered: false };
        }
      }

      const active = currentDocument();
      if (!active || active.id !== documentId) return { status: 'aborted' };

      if (active.immutable) {
        if (typeof reloadReceived === 'function') await reloadReceived(documentId);
      } else if (typeof reloadMutable === 'function') {
        await reloadMutable(documentId);
      }

      const afterReload = currentDocument();
      if (!afterReload || afterReload.id !== documentId) return { status: 'aborted' };

      if (typeof renderPreservingView === 'function') {
        renderPreservingView(documentId);
      }
      baselines.set(documentId, targetToken);
      return { status: 'followed', rerendered: true };
    }

    function runSingleFlight(documentId, targetToken) {
      const existing = activeSyncs.get(documentId);
      if (existing) return existing;
      const promise = (async () => {
        try {
          return await applyFollow(documentId, targetToken);
        } finally {
          if (activeSyncs.get(documentId) === promise) activeSyncs.delete(documentId);
        }
      })();
      activeSyncs.set(documentId, promise);
      return promise;
    }

    async function poll(documentId) {
      if (!documentId) return { status: 'idle' };
      const token = await readToken(documentId);
      if (!token) return { status: 'error' };
      const doc = currentDocument();
      if (!doc || doc.id !== documentId) return { status: 'aborted' };

      if (!baselines.has(documentId)) {
        baselines.set(documentId, token);
        return { status: 'baseline', token };
      }

      const baseline = baselines.get(documentId);
      if (token === baseline) return { status: 'unchanged', token };
      return runSingleFlight(documentId, token);
    }

    async function writeWithRetry(documentId, writeFn) {
      try {
        return await writeFn();
      } catch (err) {
        if (!isStaleError || !isStaleError(err)) throw err;
        const baseline = baselines.get(documentId);
        if (baseline === undefined) throw err;
        const latestToken = await readToken(documentId);
        if (!latestToken || latestToken === baseline) throw err;
        const doc = currentDocument();
        if (!doc || doc.id !== documentId) throw err;
        if (doc.immutable) {
          if (typeof reloadReceived === 'function') await reloadReceived(documentId);
        } else if (typeof reloadMutable === 'function') {
          await reloadMutable(documentId);
        }
        const refreshed = currentDocument();
        if (!refreshed || refreshed.id !== documentId) throw err;
        if (typeof renderPreservingView === 'function') {
          renderPreservingView(documentId);
        }
        baselines.set(documentId, latestToken);
        return await writeFn();
      }
    }

    function reset(documentId) {
      if (documentId !== undefined && documentId !== null) baselines.delete(documentId);
      else baselines.clear();
    }

    return {
      poll,
      writeWithRetry,
      reset,
      baseline: (documentId) => baselines.get(documentId),
    };
  }

  return { create };
});
