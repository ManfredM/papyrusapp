// Papyrus Web transport adapter: bridges static/api-client.js fetchImpl and
// ReadableStream turns directly to the OPFS Core Worker coordinator (REQ-PAP-444, DET-PAP-464).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebTransport = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const CSP_POLICY =
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline' data:; font-src 'self' data:; img-src 'self' data: blob:; connect-src 'self' https:; worker-src 'self'; child-src 'none'; frame-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

  const TRUST_BOUNDARY_DISCLOSURE =
    'Papyrus Web runs locally in your browser with WebAssembly and OPFS; because its static scripts load from app.papyrusapp.net, using this web version trusts app.papyrusapp.net (narrower than an offline signed macOS or Windows app).';

  function createWebFetch({ coordinator, origin = 'http://localhost' } = {}) {
    if (!coordinator || typeof coordinator.callHttp !== 'function') {
      throw new Error('coordinator with callHttp() is required');
    }

    return async function webFetch(url, init = {}) {
      const parsedUrl = new URL(String(url), origin);
      const pathWithQuery = `${parsedUrl.pathname}${parsedUrl.search}`;
      const method = String(init.method || 'GET').toUpperCase();
      const headers = {};
      if (init.headers) {
        if (typeof init.headers.forEach === 'function') {
          init.headers.forEach((v, k) => {
            headers[k] = String(v);
          });
        } else {
          for (const [k, v] of Object.entries(init.headers)) {
            headers[k] = String(v);
          }
        }
      }
      let body = null;
      if (typeof init.body === 'string' && init.body.length > 0) {
        try {
          body = JSON.parse(init.body);
        } catch (_) {
          body = { raw: init.body };
        }
      } else if (init.body && typeof init.body === 'object') {
        body = init.body;
      }

      const res = await coordinator.callHttp({
        method,
        path: pathWithQuery,
        headers,
        body,
      });

      const status = Number(res.status || 200);
      const resHeaders = new Headers(res.headers || {});
      const payload = res.body;

      return {
        ok: status >= 200 && status < 300,
        status,
        headers: resHeaders,
        async json() {
          return payload;
        },
        async text() {
          return typeof payload === 'string' ? payload : JSON.stringify(payload);
        },
      };
    };
  }

  return { createWebFetch, CSP_POLICY, TRUST_BOUNDARY_DISCLOSURE };
});
