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
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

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
    if (!bundle || bundle.schema !== 1 || bundle.drop_id !== dropId) {
      throw new Error('outbound bundle identity mismatch');
    }
    return bundle;
  }

  function isAllZero(bytes) {
    let acc = 0;
    for (let i = 0; i < bytes.byteLength; i += 1) acc |= bytes[i];
    return acc === 0;
  }

  async function deriveReturnAesKey(dropId, sharedBytes, epkBytes, senderPubBytes) {
    const ikm = concatBytes(sharedBytes, epkBytes, senderPubBytes);
    return hkdfSha256(ikm, encoder.encode(dropId), 'papyrus-drop-return-v1', 32);
  }

  async function sealReturnPayload(dropId, senderPubBytes, payloadObj, { ephKeyPair = null, nonce = null } = {}) {
    if (!payloadObj || payloadObj.drop_id !== dropId) {
      throw new Error('return payload drop_id mismatch');
    }
    if (Object.prototype.hasOwnProperty.call(payloadObj, 'ai_chat')) {
      throw new Error('AI chat transcript must never be included in return payload');
    }
    const senderPub = senderPubBytes instanceof Uint8Array ? senderPubBytes : fromBase64Url(senderPubBytes);
    if (senderPub.byteLength !== 32) throw new Error('sender return public key must be 32 bytes');

    const peerKey = await crypto.subtle.importKey('raw', senderPub, 'X25519', false, []);
    const pair = ephKeyPair || (await crypto.subtle.generateKey('X25519', true, ['deriveBits']));
    const epk = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
    const shared = new Uint8Array(
      await crypto.subtle.deriveBits({ name: 'X25519', public: peerKey }, pair.privateKey, 256),
    );
    if (isAllZero(shared)) throw new Error('small-order or invalid X25519 public key');

    const aesKeyBytes = await deriveReturnAesKey(dropId, shared, epk, senderPub);
    const aesKey = await importAesGcm(aesKeyBytes, ['encrypt']);
    const iv = nonce instanceof Uint8Array ? nonce : crypto.getRandomValues(new Uint8Array(12));
    if (iv.byteLength !== 12) throw new Error('nonce must be 12 bytes');
    const aad = encoder.encode(`papyrus-drop-return-v1\0${dropId}`);
    const pt = encoder.encode(JSON.stringify(payloadObj));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, pt));
    return {
      v: 1,
      epk: toBase64Url(epk),
      iv: toBase64Url(iv),
      ct: toBase64Url(ct),
    };
  }

  async function openReturnPayload(dropId, senderKeyPair, envelope) {
    if (!envelope || envelope.v !== 1) throw new Error('unsupported return envelope version');
    const epk = fromBase64Url(envelope.epk);
    const iv = fromBase64Url(envelope.iv);
    const ct = fromBase64Url(envelope.ct);
    if (epk.byteLength !== 32 || iv.byteLength !== 12) throw new Error('malformed return envelope');

    const senderPub = new Uint8Array(await crypto.subtle.exportKey('raw', senderKeyPair.publicKey));
    const peerKey = await crypto.subtle.importKey('raw', epk, 'X25519', false, []);
    const shared = new Uint8Array(
      await crypto.subtle.deriveBits({ name: 'X25519', public: peerKey }, senderKeyPair.privateKey, 256),
    );
    if (isAllZero(shared)) throw new Error('small-order or invalid X25519 public key');

    const aesKeyBytes = await deriveReturnAesKey(dropId, shared, epk, senderPub);
    const aesKey = await importAesGcm(aesKeyBytes, ['decrypt']);
    const aad = encoder.encode(`papyrus-drop-return-v1\0${dropId}`);
    const pt = await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad }, aesKey, ct);
    const payload = JSON.parse(decoder.decode(pt));
    if (!payload || payload.schema !== 1 || payload.drop_id !== dropId) {
      throw new Error('return payload identity mismatch');
    }
    return payload;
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
    toBase64Url,
    fromBase64Url,
    normalizeUnlockCode,
    deriveUnlockVerifier,
    deriveOutboundKey,
    sealOutboundBundle,
    openOutboundBundle,
    sealReturnPayload,
    openReturnPayload,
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
