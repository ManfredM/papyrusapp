// Portable browser cryptography for encrypted fill-and-return drops
// (REQ-PAP-452, SYS-PAP-254, DET-PAP-476, issue #2055).
// Byte-exact WebCrypto mirror of crates/papyrus-core/src/drops.rs (HKDF-SHA256,
// AES-256-GCM, and RFC 7748 X25519 sealed return envelopes) plus tab-local
// encrypted draft persistence in sessionStorage.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusDropCrypto = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const DROP_CODE_ALPHABET = '23456789ABCDEFGHJKLMNPQRSTUVWXYZ';
  const DROP_ID_RE = /^[A-Za-z0-9_-]{22}$/;
  const DROP_OUTBOUND_SCHEMA_V2 = 2;
  const DROP_RETURN_SUITE_XWING_V1 = 'xwing-aes256gcm-v1';
  const DROP_RETURN_PK_V2_BYTES = 1216;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  let defaultDropWasmCrypto = null;
  let browserDropWasmPromise = null;
  let browserDropWasmCacheKey = '';

  function setDefaultDropWasmCrypto(impl) {
    defaultDropWasmCrypto = impl || null;
  }

  function createWasmDropCrypto(callHttp) {
    if (typeof callHttp !== 'function') return null;
    async function invoke(path, body = null) {
      const res = await callHttp({ method: 'POST', path, headers: {}, body });
      if (!res || res.status < 200 || res.status >= 300) {
        const msg =
          res?.body?.message
          || res?.body?.error
          || `WASM drop route ${path} failed (${res?.status ?? 'no response'})`;
        throw new Error(msg);
      }
      return res.body;
    }
    return {
      keygenReturnV2() {
        return invoke('/api/drops/return/v2/keygen');
      },
      sealReturnV2({ dropId, senderReturnPubB64url, payload, encapsSeedB64url = null, nonceB64url = null }) {
        const body = {
          drop_id: dropId,
          sender_return_pub_b64url: senderReturnPubB64url,
          payload,
        };
        if (encapsSeedB64url) body.encaps_seed_b64url = encapsSeedB64url;
        if (nonceB64url) body.nonce_b64url = nonceB64url;
        return invoke('/api/drops/return/v2/seal', body);
      },
      openReturnV2({ dropId, senderReturnSeedB64url, envelope }) {
        return invoke('/api/drops/return/v2/open', {
          drop_id: dropId,
          sender_return_seed_b64url: senderReturnSeedB64url,
          envelope,
        });
      },
    };
  }

  async function sha384Integrity(bytes) {
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-384', bytes));
    let bin = '';
    for (let i = 0; i < digest.length; i += 1) bin += String.fromCharCode(digest[i]);
    return `sha384-${btoa(bin)}`;
  }

  async function loadBrowserDropWasmCrypto({
    wasmUrl = '/papyrus_web_wasm.wasm',
    wasmIntegrity = '',
    fetchImpl = (...args) => globalThis.fetch(...args),
    defaultFetch = false,
  } = {}) {
    if (defaultDropWasmCrypto) return defaultDropWasmCrypto;
    const expected = typeof wasmIntegrity === 'string' ? wasmIntegrity.trim() : '';
    const cacheKey = `${wasmUrl}|${expected}`;
    if (defaultFetch && browserDropWasmPromise && browserDropWasmCacheKey === cacheKey) {
      return browserDropWasmPromise;
    }
    const loader = (async () => {
      const resp = await fetchImpl(wasmUrl, { redirect: 'error' });
      if (!resp || !resp.ok) {
        throw new Error(`Failed to fetch Drop WASM module (${resp?.status ?? 'network error'})`);
      }
      if (resp.url && typeof globalThis.location?.href === 'string' && typeof URL === 'function') {
        const resolved = new URL(resp.url, globalThis.location.href);
        const expectedOrigin = globalThis.location.origin || new URL(globalThis.location.href).origin;
        if (resolved.origin !== expectedOrigin) {
          throw new Error('WASM response resolved to a non-matching origin.');
        }
      }
      const bytes = await resp.arrayBuffer();
      if (expected) {
        if (!/^sha384-[A-Za-z0-9+/=]{64}$/.test(expected) || (await sha384Integrity(bytes)) !== expected) {
          throw new Error('WASM core SHA-384 integrity verification failed.');
        }
      }
      let wasmExports = null;
      const returnBytesToWasm = (outBytes) => {
        const ptr = wasmExports.alloc(4 + outBytes.length);
        const buf = wasmExports.memory.buffer;
        new DataView(buf, ptr, 4).setUint32(0, outBytes.length, true);
        new Uint8Array(buf, ptr + 4, outBytes.length).set(outBytes);
        return ptr;
      };
      const { instance } = await WebAssembly.instantiate(bytes, {
        env: {
          host_random_fill(destPtr, len) {
            try {
              const start = destPtr >>> 0;
              const total = len >>> 0;
              if (total === 0) return 0;
              const buf = wasmExports.memory.buffer;
              if (start > buf.byteLength || total > buf.byteLength - start) return -1;
              for (let offset = 0; offset < total; offset += 65536) {
                const slice = new Uint8Array(buf, start + offset, Math.min(65536, total - offset));
                crypto.getRandomValues(slice);
              }
              return 0;
            } catch (_) {
              return -1;
            }
          },
          host_blob_rpc(_reqPtr, _reqLen) {
            return returnBytesToWasm(encoder.encode(JSON.stringify({ ok: false, error: 'unsupported' })));
          },
        },
      });
      wasmExports = instance.exports;
      return createWasmDropCrypto(async (request) => {
        const reqBytes = encoder.encode(JSON.stringify(request));
        const ptr = wasmExports.alloc(reqBytes.length);
        new Uint8Array(wasmExports.memory.buffer, ptr, reqBytes.length).set(reqBytes);
        const outPtr = wasmExports.handle_http(ptr, reqBytes.length);
        wasmExports.dealloc(ptr, reqBytes.length);
        const view = new DataView(wasmExports.memory.buffer, outPtr, 4);
        const len = view.getUint32(0, true);
        const out = new Uint8Array(wasmExports.memory.buffer, outPtr + 4, len).slice();
        wasmExports.dealloc(outPtr, 4 + len);
        return JSON.parse(decoder.decode(out));
      });
    })();
    if (defaultFetch) {
      browserDropWasmCacheKey = cacheKey;
      browserDropWasmPromise = loader.catch((err) => {
        browserDropWasmPromise = null;
        throw err;
      });
      return browserDropWasmPromise;
    }
    return loader;
  }

  function toBase64Url(bytes) {
    const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let bin = '';
    for (let i = 0; i < arr.length; i += 1) bin += String.fromCharCode(arr[i]);
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  function fromBase64Url(str) {
    if (typeof str !== 'string' || !/^[A-Za-z0-9_-]*$/.test(str)) {
      throw new Error('Malformed base64url string');
    }
    const pad = str.length % 4 === 0 ? '' : '='.repeat(4 - (str.length % 4));
    const bin = atob(str.replace(/-/g, '+').replace(/_/g, '/') + pad);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    if (toBase64Url(out) !== str) throw new Error('Non-canonical base64url string');
    return out;
  }

  function concatBytes(...parts) {
    let total = 0;
    for (const part of parts) total += part.byteLength;
    const out = new Uint8Array(total);
    let offset = 0;
    for (const part of parts) {
      out.set(part, offset);
      offset += part.byteLength;
    }
    return out;
  }

  function normalizeUnlockCode(raw) {
    const compact = String(raw || '')
      .trim()
      .toUpperCase()
      .replace(/[-\s]/g, '');
    if (compact.length !== 8) {
      throw new Error('Enter the 8-character unlock code (XXXX-XXXX).');
    }
    for (let i = 0; i < compact.length; i += 1) {
      if (!DROP_CODE_ALPHABET.includes(compact[i])) {
        throw new Error('Enter the 8-character unlock code (XXXX-XXXX).');
      }
    }
    return `${compact.slice(0, 4)}-${compact.slice(4)}`;
  }

  async function hkdfSha256(ikmBytes, saltBytes, infoStr, lengthBytes = 32) {
    const baseKey = await crypto.subtle.importKey('raw', ikmBytes, 'HKDF', false, ['deriveBits']);
    const bits = await crypto.subtle.deriveBits(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: saltBytes,
        info: encoder.encode(infoStr),
      },
      baseKey,
      lengthBytes * 8,
    );
    return new Uint8Array(bits);
  }

  async function deriveUnlockVerifier(dropId, code) {
    if (!dropId) throw new Error('dropId is required');
    const normalized = normalizeUnlockCode(code);
    return hkdfSha256(encoder.encode(normalized), encoder.encode(dropId), 'papyrus-drop-verify-v1', 32);
  }

  async function deriveOutboundKey(dropId, urlSecretBytes, code) {
    const secret = urlSecretBytes instanceof Uint8Array ? urlSecretBytes : new Uint8Array(urlSecretBytes || []);
    if (!dropId || !secret.byteLength) throw new Error('dropId and urlSecret are required');
    const normalized = normalizeUnlockCode(code);
    const ikm = concatBytes(secret, encoder.encode(normalized));
    return hkdfSha256(ikm, encoder.encode(dropId), 'papyrus-drop-enc-v1', 32);
  }

  async function importAesGcm(keyBytes, usages) {
    return crypto.subtle.importKey('raw', keyBytes, { name: 'AES-GCM' }, false, usages);
  }

  async function sealOutboundBundle(dropId, keyBytes, nonceBytes, bundleObj) {
    if (!bundleObj || bundleObj.drop_id !== dropId) {
      throw new Error('outbound bundle drop_id mismatch');
    }
    const nonce = nonceBytes instanceof Uint8Array ? nonceBytes : new Uint8Array(nonceBytes);
    if (nonce.byteLength !== 12) throw new Error('nonce must be 12 bytes');
    const aesKey = await importAesGcm(keyBytes, ['encrypt']);
    const aad = encoder.encode(`papyrus-drop-outbound-v1\0${dropId}`);
    const pt = encoder.encode(JSON.stringify(bundleObj));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce, additionalData: aad }, aesKey, pt));
    return concatBytes(nonce, ct);
  }

  async function openOutboundBundle(dropId, keyBytes, sealedBytes) {
    const data = sealedBytes instanceof Uint8Array ? sealedBytes : new Uint8Array(sealedBytes || []);
    if (data.byteLength < 12 + 16) throw new Error('outbound ciphertext is truncated');
    const nonce = data.subarray(0, 12);
    const ct = data.subarray(12);
    const aesKey = await importAesGcm(keyBytes, ['decrypt']);
    const aad = encoder.encode(`papyrus-drop-outbound-v1\0${dropId}`);
    const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: aad }, aesKey, ct);
    const bundle = JSON.parse(decoder.decode(pt));
    if (!bundle || bundle.schema !== DROP_OUTBOUND_SCHEMA_V2 || bundle.drop_id !== dropId) {
      throw new Error('outbound bundle identity mismatch');
    }
    const senderPub = fromBase64Url(bundle.sender_return_pub_b64url);
    if (senderPub.byteLength !== DROP_RETURN_PK_V2_BYTES) {
      throw new Error('outbound bundle sender_return_pub_b64url length mismatch');
    }
    return bundle;
  }

  function isAllZero(bytes) {
    let acc = 0;
    for (let i = 0; i < bytes.byteLength; i += 1) acc |= bytes[i];
    return acc === 0;
  }

  async function sealReturnPayload(
    dropId,
    senderPubBytes,
    payloadObj,
    { ephKeyPair: _ephKeyPair = null, nonce = null, encapsSeed = null, wasmCrypto = null, getWasmCrypto = null } = {},
  ) {
    if (!payloadObj || payloadObj.drop_id !== dropId) {
      throw new Error('return payload drop_id mismatch');
    }
    if (Object.prototype.hasOwnProperty.call(payloadObj, 'ai_chat')) {
      throw new Error('AI chat transcript must never be included in return payload');
    }
    const senderPub = senderPubBytes instanceof Uint8Array ? senderPubBytes : fromBase64Url(senderPubBytes);
    if (senderPub.byteLength !== DROP_RETURN_PK_V2_BYTES) {
      throw new Error('sender return public key must be 1216 bytes (X-Wing v2)');
    }
    let wasmImpl = wasmCrypto || defaultDropWasmCrypto;
    if (!wasmImpl && typeof getWasmCrypto === 'function') {
      wasmImpl = await getWasmCrypto();
    }
    if (!wasmImpl || typeof wasmImpl.sealReturnV2 !== 'function') {
      throw new Error('Post-quantum drop WASM core is not initialized.');
    }
    return wasmImpl.sealReturnV2({
      dropId,
      senderReturnPubB64url: toBase64Url(senderPub),
      payload: payloadObj,
      encapsSeedB64url: encapsSeed ? toBase64Url(encapsSeed) : null,
      nonceB64url: nonce ? toBase64Url(nonce) : null,
    });
  }

  async function openReturnPayload(
    dropId,
    senderKeyOrSeed,
    envelope,
    { wasmCrypto = null, getWasmCrypto = null } = {},
  ) {
    if (!envelope || typeof envelope !== 'object') {
      throw new Error('malformed return envelope');
    }
    if (envelope.v !== 2) {
      throw new Error('unsupported return envelope version');
    }
    if (envelope.suite !== DROP_RETURN_SUITE_XWING_V1) {
      throw new Error('unsupported return envelope suite');
    }
    let wasmImpl = wasmCrypto || defaultDropWasmCrypto;
    if (!wasmImpl && typeof getWasmCrypto === 'function') {
      wasmImpl = await getWasmCrypto();
    }
    if (!wasmImpl || typeof wasmImpl.openReturnV2 !== 'function') {
      throw new Error('Post-quantum drop WASM core is not initialized.');
    }
    const seedB64 = typeof senderKeyOrSeed === 'string'
      ? senderKeyOrSeed
      : (senderKeyOrSeed instanceof Uint8Array ? toBase64Url(senderKeyOrSeed) : '');
    if (!seedB64) {
      throw new Error('sender return v2 seed is required');
    }
    return wasmImpl.openReturnV2({
      dropId,
      senderReturnSeedB64url: seedB64,
      envelope,
    });
  }

  function draftStorageKey(dropId) {
    return `papyrus-drop-draft:${dropId}`;
  }

  function sessionStorageKey(dropId) {
    return `papyrus-drop-session:${dropId}`;
  }

  function tabStorageKey(dropId) {
    return `papyrus-drop-tab:${dropId}`;
  }

  async function deriveDraftAesKey(dropId, docKeyBytes) {
    const keyBytes = await hkdfSha256(docKeyBytes, encoder.encode(dropId), 'papyrus-drop-draft-v1', 32);
    return importAesGcm(keyBytes, ['encrypt', 'decrypt']);
  }

  async function deriveSessionAesKey(dropId, docKeyBytes) {
    const keyBytes = await hkdfSha256(docKeyBytes, encoder.encode(dropId), 'papyrus-drop-session-v1', 32);
    return importAesGcm(keyBytes, ['encrypt', 'decrypt']);
  }

  async function saveEncryptedDraft(storage, dropId, docKeyBytes, draftObj) {
    if (!storage || !dropId || !docKeyBytes) return;
    const aesKey = await deriveDraftAesKey(dropId, docKeyBytes);
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`papyrus-drop-draft-v1\0${dropId}`);
    const pt = encoder.encode(JSON.stringify(draftObj));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, pt));
    try {
      storage.setItem(draftStorageKey(dropId), JSON.stringify({
        v: 1,
        iv: toBase64Url(iv),
        ct: toBase64Url(ct),
      }));
    } catch {}
  }

  async function loadEncryptedDraft(storage, dropId, docKeyBytes) {
    if (!storage || !dropId || !docKeyBytes) return null;
    const raw = storage.getItem(draftStorageKey(dropId));
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      if (!parsed || parsed.v !== 1) return null;
      const iv = fromBase64Url(parsed.iv);
      const ct = fromBase64Url(parsed.ct);
      const aesKey = await deriveDraftAesKey(dropId, docKeyBytes);
      const aad = encoder.encode(`papyrus-drop-draft-v1\0${dropId}`);
      const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, ct);
      return JSON.parse(decoder.decode(pt));
    } catch {
      return null;
    }
  }

  function clearEncryptedDraft(storage, dropId) {
    if (!storage || !dropId) return;
    storage.removeItem(draftStorageKey(dropId));
  }

  async function saveEncryptedSession(storage, dropId, docKeyBytes, sessionObj) {
    if (!storage || !dropId || !docKeyBytes) return;
    const aesKey = await deriveSessionAesKey(dropId, docKeyBytes);
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`papyrus-drop-session-v1\0${dropId}`);
    const pt = encoder.encode(JSON.stringify(sessionObj));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, pt));
    try {
      storage.setItem(sessionStorageKey(dropId), JSON.stringify({
        v: 1,
        iv: toBase64Url(iv),
        ct: toBase64Url(ct),
      }));
    } catch {}
  }

  async function loadEncryptedSession(storage, dropId, docKeyBytes) {
    if (!storage || !dropId || !docKeyBytes) return null;
    const raw = storage.getItem(sessionStorageKey(dropId));
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      if (!parsed || parsed.v !== 1) return null;
      const iv = fromBase64Url(parsed.iv);
      const ct = fromBase64Url(parsed.ct);
      const aesKey = await deriveSessionAesKey(dropId, docKeyBytes);
      const aad = encoder.encode(`papyrus-drop-session-v1\0${dropId}`);
      const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, ct);
      return JSON.parse(decoder.decode(pt));
    } catch {
      return null;
    }
  }

  function clearEncryptedSession(storage, dropId) {
    if (!storage || !dropId) return;
    storage.removeItem(sessionStorageKey(dropId));
  }

  function saveTabSessionParams(storage, dropId, paramsObj) {
    if (!storage || !dropId || !paramsObj || typeof paramsObj !== 'object') return;
    try {
      storage.setItem(tabStorageKey(dropId), JSON.stringify(paramsObj));
    } catch {}
  }

  function loadTabSessionParams(storage, dropId) {
    if (!storage || !dropId) return null;
    const raw = storage.getItem(tabStorageKey(dropId));
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      return parsed && typeof parsed === 'object' ? parsed : null;
    } catch {
      return null;
    }
  }

  function clearTabSessionParams(storage, dropId) {
    if (!storage || !dropId) return;
    storage.removeItem(tabStorageKey(dropId));
  }

  function parseUrlDropParams(locationObj) {
    const loc = locationObj || (typeof window !== 'undefined' ? window.location : null);
    if (!loc) return { dropId: '', urlSecret: '', previewKey: '' };
    const pathname = String(loc.pathname || '');
    const search = String(loc.search || '');
    const hash = String(loc.hash || '');
    let dropId = '';
    const pathMatch = /^\/drop\/([A-Za-z0-9_-]{22})\/?$/.exec(pathname);
    if (pathMatch) {
      dropId = pathMatch[1];
    } else {
      const sp = new URLSearchParams(search);
      const candidate = sp.get('drop') || '';
      if (DROP_ID_RE.test(candidate)) dropId = candidate;
    }
    const rawHash = hash.startsWith('#') ? hash.slice(1) : hash;
    const hp = new URLSearchParams(rawHash);
    return {
      dropId,
      urlSecret: hp.get('k') || '',
      previewKey: hp.get('preview_key') || '',
    };
  }

  return {
    DROP_CODE_ALPHABET,
    DROP_OUTBOUND_SCHEMA_V2,
    DROP_RETURN_SUITE_XWING_V1,
    toBase64Url,
    fromBase64Url,
    normalizeUnlockCode,
    deriveUnlockVerifier,
    deriveOutboundKey,
    sealOutboundBundle,
    openOutboundBundle,
    sealReturnPayload,
    openReturnPayload,
    createWasmDropCrypto,
    setDefaultDropWasmCrypto,
    loadBrowserDropWasmCrypto,
    saveEncryptedDraft,
    loadEncryptedDraft,
    clearEncryptedDraft,
    saveEncryptedSession,
    loadEncryptedSession,
    clearEncryptedSession,
    saveTabSessionParams,
    loadTabSessionParams,
    clearTabSessionParams,
    parseUrlDropParams,
  };
});
