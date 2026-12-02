// Papyrus — authenticated browser HTTP transport and error translation.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusApiClient = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  class StaleDocumentError extends Error {
    constructor(message, kind = 'document') {
      super(message);
      this.name = 'StaleDocumentError';
      this.kind = kind;
    }
  }

  function documentIdFromPath(path) {
    const match = /^\/documents\/([a-z0-9-]{1,64})(?:\/|$)/.exec(path);
    return match ? match[1] : null;
  }

  function failureMessage(problem, status) {
    const body = problem && typeof problem === 'object' && !Array.isArray(problem) ? problem : {};
    const nested = body.error && typeof body.error === 'object' ? body.error.message : null;
    const code = typeof body.error === 'string' ? body.error : null;
    const text = nested || body.message || code;
    if (typeof text === 'string' && text) return text;
    return 'HTTP ' + status;
  }

  function create({ fetchImpl, getToken, translate, versionTokens, classifyRequestFailure, log }) {
    async function request(path, options = {}) {
      const { ifMatch, ifMatchToken, ifMatchDocumentId, libraryRepairRetry = false, ...init } = options;
      const docId = ifMatchDocumentId || documentIdFromPath(path);
      if (ifMatch && ifMatchToken == null && docId && !versionTokens.has(docId)) {
        await request('/documents/' + docId);
      }
      let response;
      try {
        response = await fetchImpl('/api' + path, {
          ...init,
          headers: {
            'Authorization': 'Bearer ' + getToken(),
            ...(init.body ? { 'Content-Type': 'application/json' } : {}),
            ...((ifMatch || ifMatchToken != null) && docId
              ? { 'If-Match': ifMatchToken != null ? ifMatchToken : (versionTokens.get(docId) || '') }
              : {}),
          },
        });
      } catch (error) {
        if (classifyRequestFailure(error) === 'transport') {
          log('[papyrus] api transport failure', path, error);
          throw new Error(translate('error.unreachable'));
        }
        throw error;
      }
      const etag = response.headers.get('ETag');
      if (etag && docId) versionTokens.set(docId, etag);
      if (response.status === 204) return null;
      const data = await response.json().catch(() => ({}));
      const problem = data !== null && typeof data === 'object' && !Array.isArray(data)
        ? data
        : {};
      if (response.status === 412) {
        throw new StaleDocumentError(problem.message || translate('statusmsg.changedElsewhere'));
      }
      if (problem.error === 'publication_changed') {
        throw new StaleDocumentError(problem.message || translate('version.publicationChanged'), 'publication');
      }
      if (problem.error === 'library_integrity_repaired'
          && !libraryRepairRetry
          && ['PUT', 'PATCH', 'DELETE'].includes(String(init.method || 'GET').toUpperCase())) {
        return request(path, { ...options, libraryRepairRetry: true });
      }
      if (response.status === 413) throw new Error(translate('error.documentTooLarge'));
      const folderErrorKey = {
        folder_not_found: 'folders.errorNotFound',
        folder_invalid_name: 'folders.errorInvalidName',
        folder_name_conflict: 'folders.errorDuplicate',
        folder_not_empty: 'folders.errorNotEmpty',
        folder_no_change: 'folders.errorNoChange',
      }[problem.error];
      const imageDropErrorKey = {
        image_drop_multiple: 'imageDrop.errorMultiple',
        image_drop_unsupported: 'imageDrop.errorUnsupported',
        image_drop_empty: 'imageDrop.errorEmpty',
        image_drop_too_large: 'imageDrop.errorTooLarge',
        image_drop_mismatch: 'imageDrop.errorMismatch',
        image_drop_unreadable: 'imageDrop.errorUnreadable',
        image_drop_unsafe_svg: 'imageDrop.errorUnsafeSvg',
        image_drop_position: 'imageDrop.errorPosition',
      }[problem.error];
      const historyErrorKey = {
        undo_unavailable: 'history.undoEmpty',
        redo_unavailable: 'history.redoEmpty',
      }[problem.error];
      if (!response.ok) {
        const failure = new Error(folderErrorKey || imageDropErrorKey || historyErrorKey
          ? translate(folderErrorKey || imageDropErrorKey || historyErrorKey)
          : failureMessage(problem, response.status));
        // Issue #1309: a structured refusal (an occupied destination with both
        // library summaries, or `library_moved_on`) keeps its code and body.
        failure.status = response.status;
        failure.code = typeof problem.error === 'string' ? problem.error : null;
        failure.problem = problem;
        throw failure;
      }
      return data;
    }

    async function post(path, body, contentType) {
      const response = await fetchImpl('/api' + path, {
        method: 'POST',
        headers: { 'Authorization': 'Bearer ' + getToken(), 'Content-Type': contentType },
        body,
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) throw new Error(failureMessage(data, response.status));
      return data;
    }

    const raw = (path, bytes) => post(path, bytes, 'text/html');
    const attachment = (path, file) => post(path, file, 'application/octet-stream');
    async function html(path) {
      const response = await fetchImpl('/api' + path, {
        headers: { 'Authorization': 'Bearer ' + getToken() },
      });
      if (!response.ok) {
        const data = await response.json().catch(() => ({}));
        throw new Error(failureMessage(data, response.status));
      }
      return response.text();
    }

    return { request, raw, attachment, html };
  }

  return { create, StaleDocumentError, documentIdFromPath };
});
