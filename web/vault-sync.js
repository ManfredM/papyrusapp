// Papyrus Web Vault sync controller: client-side encrypted chunks and manifests
// (`HKDF-SHA256` + `AES-256-GCM`), hybrid X-Wing device pairing (`v: 2` via
// `papyrus-web-wasm`), focus/poll propagation, and sign-out wipe
// (REQ-PAP-445, REQ-PAP-446, REQ-PAP-080, DET-PAP-465, DET-PAP-468).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebVaultSync = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const WORKING_SYNC_DEBOUNCE_MS = 10000;
  const DEFAULT_POLL_INTERVAL_MS = 30000;
  const SYNC_RECORD_MAX_PLAINTEXT_BYTES = 16 * 1024 * 1024 - 4096;
  const SYNC_BODY_INLINE_MAX_BYTES = 15 * 1024 * 1024;
  const SYNC_BODY_CHUNK_BYTES = 8 * 1024 * 1024;
  const SYNC_BODY_CHUNK_MANIFEST_PREFIX = 'PBC1\n';
  const PAIRING_SUITE_XWING_V1 = 'xwing-hkdf-sha256-aes256gcm-v1';
  const HYBRID_REQUESTER_PK_BYTES = 1216;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  let defaultPairingCrypto = null;
  let defaultVaultRecoveryCrypto = null;

  function setDefaultPairingCrypto(impl) {
    defaultPairingCrypto = impl || null;
  }

  function setDefaultVaultRecoveryCrypto(impl) {
    defaultVaultRecoveryCrypto = impl || null;
  }

  function bytesToBase64(bytes) {
    const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let bin = '';
    for (let i = 0; i < arr.length; i += 1) bin += String.fromCharCode(arr[i]);
    return btoa(bin);
  }

  function base64ToBytes(b64) {
    const bin = atob(String(b64 || ''));
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    return out;
  }

  function createWasmPairingCrypto(callHttp) {
    if (typeof callHttp !== 'function') return null;
    async function invoke(path, body = null) {
      const res = await callHttp({ method: 'POST', path, headers: {}, body });
      if (!res || res.status < 200 || res.status >= 300) {
        const msg =
          res?.body?.message
          || res?.body?.error
          || `WASM pairing route ${path} failed (${res?.status ?? 'no response'})`;
        throw new Error(msg);
      }
      return res.body;
    }
    return {
      async keygen() {
        const b = await invoke('/api/vault/pairing/v2/keygen');
        return {
          version: b.v,
          suite: b.suite,
          publicKey: b.public_key,
          secretSeed: b.secret_seed,
        };
      },
      async encapsulate(requesterPublicKey) {
        const b = await invoke('/api/vault/pairing/v2/encapsulate', {
          requester_public_key: requesterPublicKey,
        });
        return {
          version: b.v,
          suite: b.suite,
          approverPublicKey: b.approver_public_key,
          epk: b.epk,
          kemCt: b.kem_ct,
          sharedSecret: b.shared_secret,
        };
      },
      async seal({
        pairId,
        shortCode,
        requesterPublicKey,
        payloadB64,
        approverPublicKey = null,
        epk = null,
        kemCt = null,
        sharedSecret = null,
      }) {
        const body = {
          pair_id: pairId,
          short_code: shortCode,
          requester_public_key: requesterPublicKey,
          payload_b64: payloadB64,
        };
        if (approverPublicKey && epk && kemCt && sharedSecret) {
          body.approver_public_key = approverPublicKey;
          body.epk = epk;
          body.kem_ct = kemCt;
          body.shared_secret = sharedSecret;
        }
        const b = await invoke('/api/vault/pairing/v2/seal', body);
        return {
          approverPublicKey: b.approver_public_key,
          envelope: b.envelope,
        };
      },
      async open({ pairId, shortCode, secretSeed, approverPublicKey, envelope }) {
        const b = await invoke('/api/vault/pairing/v2/open', {
          pair_id: pairId,
          short_code: shortCode,
          secret_seed: secretSeed,
          approver_public_key: approverPublicKey,
          envelope,
        });
        return b.payload_b64;
      },
    };
  }

  function createWasmVaultRecoveryCrypto(callHttp) {
    if (typeof callHttp !== 'function') return null;
    async function invoke(path, body) {
      const res = await callHttp({ method: 'POST', path, headers: {}, body });
      if (!res || res.status < 200 || res.status >= 300) {
        const msg =
          res?.body?.message
          || res?.body?.error
          || `WASM vault recovery route ${path} failed (${res?.status ?? 'no response'})`;
        throw new Error(msg);
      }
      return res.body;
    }
    return {
      async accessKey(recoverySecretBytes) {
        const b = await invoke('/api/vault/recovery/v2/access-key', {
          recovery_secret_b64url: toBase64Url(recoverySecretBytes),
        });
        return b.access_public_key;
      },
      async signDevice(recoverySecretBytes, origin, accountId, nonce) {
        const b = await invoke('/api/vault/recovery/v2/sign-device', {
          recovery_secret_b64url: toBase64Url(recoverySecretBytes),
          origin,
          account_id: accountId,
          nonce,
        });
        return {
          alg: b.alg,
          signature: b.signature,
          pqSignature: b.pq_signature,
        };
      },
    };
  }

  function isHybridRequesterKey(b64u) {
    try {
      return fromBase64Url(String(b64u || '').trim()).byteLength === HYBRID_REQUESTER_PK_BYTES;
    } catch (_) {
      return false;
    }
  }

  function normalizedSettingSubpath(relativePath) {
    const normalized = String(relativePath || '').replace(/\\/g, '/');
    const trimmed = normalized.replace(/^(\.\/)+/, '').replace(/^\/+/, '');
    for (const prefix of ['identities/profiles/', 'identities/retired/']) {
      if (trimmed.startsWith(prefix)) {
        const rest = trimmed.slice(prefix.length);
        const slash = rest.indexOf('/');
        if (slash !== -1) return rest.slice(slash + 1);
      }
    }
    return trimmed;
  }

  function isVaultExcludedPath(relativePath) {
    const raw = String(relativePath || '').replace(/\\/g, '/').replace(/^\/+/, '');
    if (!raw || raw.startsWith('cache/') || raw.startsWith('models/') || raw.startsWith('logs/') || raw.startsWith('tmp/')) {
      return true;
    }
    const sub = normalizedSettingSubpath(raw);
    if (
      sub === 'selection.json'
      || sub === '.local-model-selection.json'
      || sub === 'sources.json'
      || sub === 'source-access.json'
      || sub === 'source-symlink-consents.json'
      || sub === 'speech-downloads.json'
      || sub.startsWith('speech-downloads/')
      || sub.startsWith('models/')
    ) {
      return true;
    }
    return false;
  }

  function isDesktopShieldMetadataPath(relativePath) {
    const sub = normalizedSettingSubpath(relativePath);
    return sub === 'privacy-shield/choices.json' || sub.startsWith('privacy-shield/tables/');
  }

  function filterSyncableEntries(entries, { allowMutateDesktopShield = false } = {}) {
    const out = [];
    for (const entry of entries || []) {
      if (!entry || isVaultExcludedPath(entry.path)) continue;
      if (isDesktopShieldMetadataPath(entry.path)) {
        out.push({
          ...entry,
          readOnlyOnWeb: !allowMutateDesktopShield,
        });
      } else {
        out.push(entry);
      }
    }
    return out;
  }

  function toBase64Url(bytes) {
    let bin = '';
    const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    for (let i = 0; i < arr.length; i += 1) bin += String.fromCharCode(arr[i]);
    return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  function fromBase64Url(str) {
    const pad = str.length % 4 === 0 ? '' : '='.repeat(4 - (str.length % 4));
    const bin = atob(str.replace(/-/g, '+').replace(/_/g, '/') + pad);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    return out;
  }

  async function sha256Hex(bytes) {
    const digest = await crypto.subtle.digest('SHA-256', bytes);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }

  function decodeSearchEntities(text) {
    return String(text || '').replace(/&(#x[0-9a-f]+|#\d+|amp|lt|gt|quot|apos|nbsp);/gi, (full, ent) => {
      const low = ent.toLowerCase();
      if (low === 'amp') return '&';
      if (low === 'lt') return '<';
      if (low === 'gt') return '>';
      if (low === 'quot') return '"';
      if (low === 'apos' || low === '#39') return "'";
      if (low === 'nbsp') return ' ';
      if (low.startsWith('#x')) {
        const cp = Number.parseInt(low.slice(2), 16);
        return Number.isFinite(cp) && cp > 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : full;
      }
      if (low.startsWith('#')) {
        const cp = Number.parseInt(low.slice(1), 10);
        return Number.isFinite(cp) && cp > 0 && cp <= 0x10ffff ? String.fromCodePoint(cp) : full;
      }
      return full;
    });
  }

  function extractSearchableText(html) {
    const cleaned = String(html || '')
      .replace(/<script\b[\s\S]*?(?:<\/script>|$)/gi, ' ')
      .replace(/<style\b[\s\S]*?(?:<\/style>|$)/gi, ' ')
      .replace(/<svg\b[\s\S]*?(?:<\/svg>|$)/gi, ' ')
      .replace(/<[^>]*>/g, ' ');
    return decodeSearchEntities(cleaned).replace(/\s+/g, ' ').trim();
  }

  function buildDocSearchRecord(docId, title, bodyHtml) {
    return {
      schema: 1,
      id: String(docId || ''),
      title: String(title || ''),
      text: extractSearchableText(bodyHtml),
    };
  }

  function randomId16() {
    return toBase64Url(crypto.getRandomValues(new Uint8Array(16)));
  }

  function encodeWalkSignature(entries) {
    return entries
      .map((e) => `${e.path}:${e.chunkId || e.bytes.byteLength}`)
      .sort()
      .join('|');
  }

  function isIndexHydrationRecord(rec, { providerKeySyncEnabled = true } = {}) {
    if (!rec) return false;
    if (rec.kind === 'provider-keys') return Boolean(providerKeySyncEnabled);
    return (
      rec.kind === 'index'
      || rec.kind === 'doc_meta'
      || rec.kind === 'preferences'
      || rec.kind === 'folders'
      || rec.kind === 'shield'
    );
  }

  function planIndexHydration(remoteRecords, localRevisions = {}, { providerKeySyncEnabled = true } = {}) {
    const immediatePull = [];
    const lazyAvailable = [];
    const localDeletes = [];
    for (const rec of remoteRecords || []) {
      if (rec.kind === 'provider-keys' && !providerKeySyncEnabled) continue;
      if (rec.deleted) {
        if (Object.prototype.hasOwnProperty.call(localRevisions, rec.key)) {
          localDeletes.push(rec.key);
        }
        continue;
      }
      if (localRevisions[rec.key] === rec.revision) continue;
      if (isIndexHydrationRecord(rec, { providerKeySyncEnabled })) {
        immediatePull.push(rec);
      } else {
        lazyAvailable.push(rec);
      }
    }
    return { immediatePull, lazyAvailable, localDeletes };
  }

  function sanitizeIdFragment(raw) {
    return String(raw || '')
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 18);
  }

  function buildConflictCopySpec(originalId, originalTitle, deviceLabel, dateYmd = new Date().toISOString().slice(0, 10)) {
    const base = sanitizeIdFragment(originalId) || 'doc';
    const tail = sanitizeIdFragment(toBase64Url(crypto.getRandomValues(new Uint8Array(4)))) || 'copy';
    const docId = `${base}-conflict-${tail}`.slice(0, 64).replace(/-+$/g, '');
    const titleBase = String(originalTitle || '').trim() || 'Untitled document';
    const device = String(deviceLabel || '').trim() || 'another computer';
    const title = `${titleBase} (conflict from ${device}, ${dateYmd})`;
    return {
      docId,
      title,
      notice: `Saved your edits as "${title}" because the original changed on another computer.`,
    };
  }

  async function deriveRecordNameKey(masterKeyBytes, accountId) {
    const hkdfBase = await crypto.subtle.importKey('raw', masterKeyBytes, 'HKDF', false, ['deriveKey']);
    return crypto.subtle.deriveKey(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: encoder.encode(String(accountId || '')),
        info: encoder.encode('papyrus-vault-chunk-name-v1'),
      },
      hkdfBase,
      { name: 'HMAC', hash: 'SHA-256', length: 256 },
      false,
      ['sign'],
    );
  }

  const CHUNK_MAGIC = encoder.encode('PVC1');
  const MANIFEST_MAGIC = encoder.encode('PVM1');
  const SYNC_RECORD_MAGIC_V3 = new Uint8Array([0x50, 0x53, 0x52, 0x33]); // "PSR3"

  async function sha256Hex(input) {
    const bytes = toUint8(input);
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    return Array.from(digest)
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }

  async function verifyLinkedBodyHash(expectedBodyHash, bodyInput) {
    const expected = typeof expectedBodyHash === 'string' ? expectedBodyHash.trim() : '';
    if (!/^[0-9a-f]{64}$/.test(expected)) {
      throw new Error('Missing or malformed linked body_hash in synced document metadata.');
    }
    const actual = await sha256Hex(bodyInput);
    if (actual !== expected) {
      throw new Error('Synced document body failed body_hash integrity verification.');
    }
    return true;
  }

  function isValidHexSha256(value) {
    return typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
  }

  function isValidSyncSlot(slot) {
    return typeof slot === 'string' && /^[a-z0-9-]{1,64}$/.test(slot);
  }

  function syncBodyChunkKey(slot, chunkSha256) {
    if (!isValidSyncSlot(slot)) {
      throw new Error('Invalid synced document slot.');
    }
    const sha = String(chunkSha256 || '').trim();
    if (!isValidHexSha256(sha)) {
      throw new Error('Invalid chunk SHA-256 digest.');
    }
    return `doc/${slot}/asset/bc-${sha.slice(0, 32)}`;
  }

  async function splitBodyIntoChunks(slot, bodyInput, chunkSize = SYNC_BODY_CHUNK_BYTES) {
    if (!Number.isInteger(chunkSize) || chunkSize <= 0) {
      throw new Error('chunkSize must be a positive integer.');
    }
    if (!isValidSyncSlot(slot)) {
      throw new Error('Invalid synced document slot.');
    }
    const bodyBytes = toUint8(bodyInput);
    if (bodyBytes.byteLength === 0) {
      throw new Error('Cannot chunk an empty document body.');
    }
    const bodyHash = await sha256Hex(bodyBytes);
    const chunks = [];
    const payloads = [];
    for (let offset = 0; offset < bodyBytes.byteLength; offset += chunkSize) {
      const slice = bodyBytes.subarray(offset, Math.min(offset + chunkSize, bodyBytes.byteLength));
      const sha256 = await sha256Hex(slice);
      const key = syncBodyChunkKey(slot, sha256);
      chunks.push({ key, sha256, bytes: slice.byteLength });
      payloads.push({ key, bytes: slice });
    }
    return {
      manifest: {
        v: 1,
        total_bytes: bodyBytes.byteLength,
        body_hash: bodyHash,
        chunks,
      },
      payloads,
    };
  }

  function encodeChunkedBodyManifest(manifest) {
    return encoder.encode(SYNC_BODY_CHUNK_MANIFEST_PREFIX + JSON.stringify(manifest));
  }

  function decodeChunkedBodyManifest(slot, expectedBodyHash, rawInput) {
    if (!isValidSyncSlot(slot)) {
      throw new Error('Invalid synced document slot.');
    }
    const bytes = toUint8(rawInput);
    if (
      bytes.byteLength < 5
      || bytes[0] !== 0x50
      || bytes[1] !== 0x42
      || bytes[2] !== 0x43
      || bytes[3] !== 0x31
      || bytes[4] !== 0x0a
    ) {
      throw new Error('Missing PBC1 chunked body manifest prefix.');
    }
    const manifest = JSON.parse(decoder.decode(bytes.subarray(5)));
    if (!manifest || typeof manifest !== 'object' || manifest.v !== 1) {
      throw new Error(`Unsupported chunked body manifest version: ${manifest?.v}`);
    }
    if (!Array.isArray(manifest.chunks) || manifest.chunks.length === 0) {
      throw new Error('Chunked body manifest contains no chunks.');
    }
    const manifestHash = typeof manifest.body_hash === 'string' ? manifest.body_hash.trim() : '';
    if (!isValidHexSha256(manifestHash)) {
      throw new Error('Invalid body_hash in chunked body manifest.');
    }
    if (expectedBodyHash !== null && expectedBodyHash !== undefined) {
      const expected = typeof expectedBodyHash === 'string' ? expectedBodyHash.trim() : '';
      if (!isValidHexSha256(expected)) {
        throw new Error('Missing or malformed linked body_hash in synced document metadata.');
      }
      if (expected !== manifestHash) {
        throw new Error('Chunked body manifest body_hash does not match metadata body_hash.');
      }
    }
    let summed = 0;
    for (const chunk of manifest.chunks) {
      if (!chunk || !Number.isInteger(chunk.bytes) || chunk.bytes <= 0) {
        throw new Error('Chunked body manifest contains invalid chunk byte count.');
      }
      if (!isValidHexSha256(chunk.sha256)) {
        throw new Error('Invalid chunk SHA-256 in chunked body manifest.');
      }
      const expectedKey = syncBodyChunkKey(slot, chunk.sha256);
      if (chunk.key !== expectedKey) {
        throw new Error('Chunked body manifest chunk key does not match digest.');
      }
      summed += chunk.bytes;
    }
    if (!Number.isInteger(manifest.total_bytes) || summed !== manifest.total_bytes) {
      throw new Error('Chunked body manifest total_bytes disagrees with chunk sizes.');
    }
    return manifest;
  }

  async function reassembleChunkedBody(manifest, chunkPayloads) {
    if (!Array.isArray(chunkPayloads) || chunkPayloads.length !== manifest.chunks.length) {
      throw new Error('Chunk payload count does not match chunked body manifest.');
    }
    const out = new Uint8Array(manifest.total_bytes);
    let offset = 0;
    for (let i = 0; i < manifest.chunks.length; i += 1) {
      const chunkRef = manifest.chunks[i];
      const payload = toUint8(chunkPayloads[i]);
      if (payload.byteLength !== chunkRef.bytes) {
        throw new Error('Chunk payload length disagrees with chunked body manifest.');
      }
      if ((await sha256Hex(payload)) !== chunkRef.sha256) {
        throw new Error('Chunk payload SHA-256 disagrees with chunked body manifest.');
      }
      out.set(payload, offset);
      offset += payload.byteLength;
    }
    if (offset !== manifest.total_bytes) {
      throw new Error('Reassembled body length disagrees with chunked body manifest.');
    }
    await verifyLinkedBodyHash(manifest.body_hash, out);
    return out;
  }

  function assertMasterKeyBytes(masterKeyBytes) {
    if (!(masterKeyBytes instanceof Uint8Array) || masterKeyBytes.byteLength !== 32) {
      throw new Error('Vault master key is missing or invalid (expected 32 bytes).');
    }
    return masterKeyBytes;
  }

  function toUint8(value) {
    if (value instanceof Uint8Array) return value;
    if (value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
      return new Uint8Array(value.buffer || value, value.byteOffset || 0, value.byteLength);
    }
    return encoder.encode(String(value ?? ''));
  }

  async function deriveVaultV1RawKey(ikmBytes, infoString) {
    const hkdfBase = await crypto.subtle.importKey('raw', toUint8(ikmBytes), 'HKDF', false, ['deriveBits']);
    const bits = await crypto.subtle.deriveBits(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: new Uint8Array(0),
        info: encoder.encode(infoString),
      },
      hkdfBase,
      256,
    );
    return new Uint8Array(bits);
  }

  async function vaultChunkId(masterKeyBytes, plaintextBytes) {
    assertMasterKeyBytes(masterKeyBytes);
    const rawNameKey = await deriveVaultV1RawKey(masterKeyBytes, 'papyrus-vault-v1 chunk-name');
    const hmacKey = await crypto.subtle.importKey('raw', rawNameKey, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
    const sig = await crypto.subtle.sign('HMAC', hmacKey, toUint8(plaintextBytes));
    return Array.from(new Uint8Array(sig))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }

  async function sealVaultChunk(masterKeyBytes, chunkId, plaintextBytes) {
    assertMasterKeyBytes(masterKeyBytes);
    const contentKey = await deriveVaultV1RawKey(masterKeyBytes, 'papyrus-vault-v1 content');
    const rawChunkKey = await deriveVaultV1RawKey(contentKey, `papyrus-vault-v1 chunk ${chunkId}`);
    const aesKey = await crypto.subtle.importKey('raw', rawChunkKey, { name: 'AES-GCM', length: 256 }, false, ['encrypt']);
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    const sealed = new Uint8Array(await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: encoder.encode(String(chunkId)) },
      aesKey,
      toUint8(plaintextBytes),
    ));
    const out = new Uint8Array(4 + 12 + sealed.byteLength);
    out.set(CHUNK_MAGIC, 0);
    out.set(nonce, 4);
    out.set(sealed, 16);
    return out;
  }

  async function openVaultChunk(masterKeyBytes, chunkId, objectBytes) {
    assertMasterKeyBytes(masterKeyBytes);
    const object = toUint8(objectBytes);
    if (
      object.byteLength < 4 + 12 + 16
      || object[0] !== CHUNK_MAGIC[0] || object[1] !== CHUNK_MAGIC[1]
      || object[2] !== CHUNK_MAGIC[2] || object[3] !== CHUNK_MAGIC[3]
    ) {
      throw new Error('This Vault chunk could not be read safely.');
    }
    const nonce = object.subarray(4, 16);
    const contentKey = await deriveVaultV1RawKey(masterKeyBytes, 'papyrus-vault-v1 content');
    const rawChunkKey = await deriveVaultV1RawKey(contentKey, `papyrus-vault-v1 chunk ${chunkId}`);
    const aesKey = await crypto.subtle.importKey('raw', rawChunkKey, { name: 'AES-GCM', length: 256 }, false, ['decrypt']);
    const plain = new Uint8Array(await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: encoder.encode(String(chunkId)) },
      aesKey,
      object.subarray(16),
    ));
    const expectedId = await vaultChunkId(masterKeyBytes, plain);
    if (expectedId !== chunkId) {
      throw new Error('This Vault chunk failed integrity verification.');
    }
    return plain;
  }

  async function sealVaultManifest(masterKeyBytes, accountId, generationId, manifestObj) {
    assertMasterKeyBytes(masterKeyBytes);
    const rawManifestKey = await deriveVaultV1RawKey(masterKeyBytes, 'papyrus-vault-v1 manifest');
    const aesKey = await crypto.subtle.importKey('raw', rawManifestKey, { name: 'AES-GCM', length: 256 }, false, ['encrypt']);
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`${accountId}\n${generationId}`);
    const jsonBytes = encoder.encode(JSON.stringify(manifestObj));
    const sealed = new Uint8Array(await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: aad },
      aesKey,
      jsonBytes,
    ));
    const out = new Uint8Array(4 + 12 + sealed.byteLength);
    out.set(MANIFEST_MAGIC, 0);
    out.set(nonce, 4);
    out.set(sealed, 16);
    return out;
  }

  async function openVaultManifest(
    masterKeyBytes,
    accountId,
    generationId,
    objectBytes,
    { minSeq = 0, minCreatedMs = 0 } = {},
  ) {
    assertMasterKeyBytes(masterKeyBytes);
    const object = toUint8(objectBytes);
    if (
      object.byteLength < 32
      || object[0] !== MANIFEST_MAGIC[0] || object[1] !== MANIFEST_MAGIC[1]
      || object[2] !== MANIFEST_MAGIC[2] || object[3] !== MANIFEST_MAGIC[3]
    ) {
      throw new Error('This Vault manifest could not be read safely.');
    }
    const nonce = object.subarray(4, 16);
    const rawManifestKey = await deriveVaultV1RawKey(masterKeyBytes, 'papyrus-vault-v1 manifest');
    const aesKey = await crypto.subtle.importKey('raw', rawManifestKey, { name: 'AES-GCM', length: 256 }, false, ['decrypt']);
    const aad = encoder.encode(`${accountId}\n${generationId}`);
    const jsonBytes = new Uint8Array(await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: aad },
      aesKey,
      object.subarray(16),
    ));
    const parsed = JSON.parse(decoder.decode(jsonBytes));
    const seqFloor = Number(minSeq || 0);
    const createdFloor = Number(minCreatedMs || 0);
    if (seqFloor > 0 && Number(parsed.generation_seq || 0) < seqFloor) {
      throw new Error('This Vault manifest generation sequence rolled back.');
    }
    if (createdFloor > 0 && Number(parsed.created_ms || 0) < createdFloor) {
      throw new Error('This Vault manifest timestamp rolled back.');
    }
    return parsed;
  }

  async function opaqueDocRecordSlot(masterKeyBytes, accountId, docId) {
    assertMasterKeyBytes(masterKeyBytes);
    const nameKey = await deriveRecordNameKey(masterKeyBytes, accountId);
    const sig = await crypto.subtle.sign('HMAC', nameKey, encoder.encode(String(docId || '')));
    return Array.from(new Uint8Array(sig))
      .map((b) => b.toString(16).padStart(2, '0'))
      .join('');
  }

  async function deriveRecordAesKey(masterKeyBytes, accountId) {
    const hkdfBase = await crypto.subtle.importKey('raw', masterKeyBytes, 'HKDF', false, ['deriveKey']);
    return crypto.subtle.deriveKey(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: encoder.encode(String(accountId || '')),
        info: encoder.encode('papyrus-vault-chunk-enc-v1'),
      },
      hkdfBase,
      { name: 'AES-GCM', length: 256 },
      false,
      ['encrypt', 'decrypt'],
    );
  }

  async function sealSyncRecordV3(masterKeyBytes, accountId, recordKey, seq, plaintextBytes) {
    assertMasterKeyBytes(masterKeyBytes);
    const seqBig = BigInt(seq);
    if (seqBig < 1n) {
      throw new Error('Sync record sequence must be >= 1');
    }
    const aesKey = await deriveRecordAesKey(masterKeyBytes, accountId);
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`papyrus-sync-record-v3\0${accountId}\0${recordKey}\0${seqBig.toString()}`);
    const plain = plaintextBytes instanceof Uint8Array
      ? plaintextBytes
      : encoder.encode(String(plaintextBytes ?? ''));
    const ct = await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: aad },
      aesKey,
      plain,
    );
    const out = new Uint8Array(24 + ct.byteLength);
    out.set(SYNC_RECORD_MAGIC_V3, 0);
    new DataView(out.buffer, out.byteOffset, out.byteLength).setBigUint64(4, seqBig, false);
    out.set(nonce, 12);
    out.set(new Uint8Array(ct), 24);
    return out;
  }

  async function openSyncRecordV3(
    masterKeyBytes,
    accountId,
    recordKey,
    sealedBytes,
    { minSeq = 1 } = {},
  ) {
    assertMasterKeyBytes(masterKeyBytes);
    const bytes = sealedBytes instanceof Uint8Array ? sealedBytes : new Uint8Array(sealedBytes);
    if (
      bytes.byteLength < 40
      || bytes[0] !== SYNC_RECORD_MAGIC_V3[0]
      || bytes[1] !== SYNC_RECORD_MAGIC_V3[1]
      || bytes[2] !== SYNC_RECORD_MAGIC_V3[2]
      || bytes[3] !== SYNC_RECORD_MAGIC_V3[3]
    ) {
      throw new Error('Corrupt or unsupported encrypted sync record (PSR3 required)');
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const seqBig = view.getBigUint64(4, false);
    const floorBig = BigInt(Math.max(1, Number(minSeq || 1)));
    if (seqBig < 1n || seqBig < floorBig) {
      throw new Error(`Encrypted sync record rollback detected (${seqBig.toString()} < ${floorBig.toString()})`);
    }
    const aesKey = await deriveRecordAesKey(masterKeyBytes, accountId);
    const nonce = bytes.subarray(12, 24);
    const ct = bytes.subarray(24);
    const aad = encoder.encode(`papyrus-sync-record-v3\0${accountId}\0${recordKey}\0${seqBig.toString()}`);
    const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: aad }, aesKey, ct);
    return { seq: Number(seqBig), bytes: new Uint8Array(plain) };
  }

  async function sealSyncRecord(masterKeyBytes, accountId, recordKey, plaintextBytes, seq = 1) {
    return sealSyncRecordV3(masterKeyBytes, accountId, recordKey, seq, plaintextBytes);
  }

  async function openSyncRecord(masterKeyBytes, accountId, recordKey, sealedBytes, opts = {}) {
    const opened = await openSyncRecordV3(masterKeyBytes, accountId, recordKey, sealedBytes, opts);
    return opened.bytes;
  }

  // ---- Zero-knowledge X-Wing device pairing (DET-PAP-467, #2216, #2262) -

  async function pkCommitment(pubKeyB64u) {
    const raw = fromBase64Url(String(pubKeyB64u || '').trim());
    const digest = await crypto.subtle.digest('SHA-256', raw);
    return toBase64Url(new Uint8Array(digest));
  }

  function constantTimeEqualStr(a, b) {
    const ab = encoder.encode(String(a || ''));
    const bb = encoder.encode(String(b || ''));
    if (ab.length !== bb.length) return false;
    let diff = 0;
    for (let i = 0; i < ab.length; i += 1) diff |= ab[i] ^ bb[i];
    return diff === 0;
  }

  function parsePairingInput(raw) {
    const trimmed = String(raw || '').trim();
    let codePart = trimmed;
    let pkCommit = null;
    if (/^papyrus-pair:\/\/v1\//i.test(trimmed)) {
      const rest = trimmed.replace(/^papyrus-pair:\/\/v1\//i, '');
      const hashIdx = rest.indexOf('#');
      if (hashIdx >= 0) {
        codePart = rest.slice(0, hashIdx);
        const frag = rest.slice(hashIdx + 1).trim();
        if (!frag.startsWith('pk=')) {
          throw new Error('Invalid Vault pairing QR code.');
        }
        const pk = frag.slice(3);
        if (!/^[A-Za-z0-9_-]{43}$/.test(pk)) {
          throw new Error('Invalid Vault pairing QR code.');
        }
        pkCommit = pk;
      } else {
        codePart = rest;
      }
    } else if (trimmed.includes('#')) {
      throw new Error('Invalid Vault pairing QR code.');
    }
    const alnum = codePart.toUpperCase().replace(/[^0-9A-Z]/g, '');
    const shortCode = alnum.length === 8 ? `${alnum.slice(0, 4)}-${alnum.slice(4)}` : codePart.toUpperCase();
    return { shortCode, pkCommit };
  }

  async function computeSasCommit(pairId, shortCode, requesterPubB64u, approverPubB64u, approverNonceB64u) {
    const msg = encoder.encode(
      `papyrus-pair-sas-commit-v1\0${pairId}\0${shortCode}\0${requesterPubB64u}\0${approverPubB64u}\0${approverNonceB64u}`,
    );
    const digest = await crypto.subtle.digest('SHA-256', msg);
    return toBase64Url(new Uint8Array(digest));
  }

  async function computeSasCode(pairId, shortCode, requesterPubB64u, approverPubB64u, requesterNonceB64u, approverNonceB64u) {
    const msg = encoder.encode(
      `papyrus-pair-sas-v1\0${pairId}\0${shortCode}\0${requesterPubB64u}\0${approverPubB64u}\0${requesterNonceB64u}\0${approverNonceB64u}`,
    );
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', msg));
    const num = ((digest[0] << 24) | (digest[1] << 16) | (digest[2] << 8) | digest[3]) >>> 0;
    const mod = num % 1000000;
    const hi = String(Math.floor(mod / 1000)).padStart(3, '0');
    const lo = String(mod % 1000).padStart(3, '0');
    return `${hi}-${lo}`;
  }

  async function startPairing({
    storeOrigin,
    label = 'Browser device',
    fetchImpl = (...args) => globalThis.fetch(...args),
    pairingCrypto = null,
  }) {
    const cryptoImpl = pairingCrypto || defaultPairingCrypto;
    if (!cryptoImpl || typeof cryptoImpl.keygen !== 'function') {
      throw new Error('Post-quantum pairing WASM core is not initialized.');
    }
    const base = String(storeOrigin).replace(/\/+$/, '');
    const kp = await cryptoImpl.keygen();
    const requesterPublicKey = kp.publicKey;
    const requesterPkCommit = await pkCommitment(requesterPublicKey);
    const requesterNonce = toBase64Url(crypto.getRandomValues(new Uint8Array(16)));
    const res = await fetchImpl(`${base}/v1/vaults/pair/start`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ requester_public_key: requesterPublicKey, label }),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Pairing start failed (${res.status})`);
    return {
      version: 2,
      suite: PAIRING_SUITE_XWING_V1,
      pairId: data.pair_id,
      shortCode: data.short_code,
      claimSecret: data.claim_secret,
      expiresMs: data.expires_ms,
      requesterPublicKey,
      requesterPkCommit,
      requesterNonce,
      qrUri: `papyrus-pair://v1/${data.short_code}#pk=${requesterPkCommit}`,
      secretSeed: kp.secretSeed,
      privateKey: null,
      approverPublicKey: null,
      sasCommit: null,
      sasCode: null,
    };
  }

  function parseShortCodeOrUri(raw) {
    return parsePairingInput(raw).shortCode;
  }

  const RECOVERY_CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
  const ED25519_PKCS8_PREFIX = new Uint8Array([
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06,
    0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
  ]);

  async function parseRecoveryCode(code) {
    const cleaned = String(code || '')
      .replace(/[\s-]+/g, '')
      .toUpperCase()
      .replace(/O/g, '0')
      .replace(/[IL]/g, '1');
    if (!cleaned.startsWith('PV1')) {
      throw new Error('This recovery code is mistyped. Check it and try again.');
    }
    const body = cleaned.slice(3);
    const bytes = [];
    let buffer = 0;
    let bits = 0;
    for (let i = 0; i < body.length; i += 1) {
      const value = RECOVERY_CROCKFORD.indexOf(body[i]);
      if (value < 0) {
        throw new Error('This recovery code is mistyped. Check it and try again.');
      }
      buffer = (buffer << 5) | value;
      bits += 5;
      if (bits >= 8) {
        bits -= 8;
        bytes.push((buffer >>> bits) & 0xff);
      }
    }
    const paddingClear = (buffer & ((1 << bits) - 1)) === 0;
    if (bytes.length !== 34 || bits >= 5 || !paddingClear) {
      throw new Error('This recovery code is mistyped. Check it and try again.');
    }
    const secret = new Uint8Array(bytes.slice(0, 32));
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', secret));
    if (digest[0] !== bytes[32] || digest[1] !== bytes[33]) {
      secret.fill(0);
      throw new Error('This recovery code is mistyped. Check it and try again.');
    }
    return secret;
  }

  async function deriveRecoveryKeys(secretBytes) {
    const hkdfKey = await crypto.subtle.importKey('raw', secretBytes, 'HKDF', false, ['deriveBits']);
    const wrapBits = await crypto.subtle.deriveBits(
      { name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: encoder.encode('papyrus-vault-v1 wrap') },
      hkdfKey,
      256,
    );
    const wrappingKey = await crypto.subtle.importKey(
      'raw',
      wrapBits,
      { name: 'AES-GCM', length: 256 },
      false,
      ['decrypt'],
    );
    const accessSeed = new Uint8Array(await crypto.subtle.deriveBits(
      { name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: encoder.encode('papyrus-vault-v1 access') },
      hkdfKey,
      256,
    ));
    const pkcs8 = new Uint8Array(ED25519_PKCS8_PREFIX.length + 32);
    pkcs8.set(ED25519_PKCS8_PREFIX, 0);
    pkcs8.set(accessSeed, ED25519_PKCS8_PREFIX.length);
    accessSeed.fill(0);
    const accessSigningKey = await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'Ed25519' }, true, ['sign']);
    pkcs8.fill(0);
    const jwk = await crypto.subtle.exportKey('jwk', accessSigningKey);
    if (!jwk || typeof jwk.x !== 'string') {
      throw new Error('Failed to derive Vault recovery public key.');
    }
    return {
      wrappingKey,
      accessSigningKey,
      accessPublicKey: jwk.x,
    };
  }

  async function unwrapVaultKey(wrappedKeyJson, wrappingKey, accountId) {
    const parsed = typeof wrappedKeyJson === 'string' ? JSON.parse(wrappedKeyJson) : wrappedKeyJson;
    if (!parsed || parsed.format !== 'papyrus-vault-key-v1' || typeof parsed.nonce !== 'string' || typeof parsed.ciphertext !== 'string') {
      throw new Error('This backup could not be read safely.');
    }
    const nonce = fromBase64Url(parsed.nonce);
    const ciphertext = fromBase64Url(parsed.ciphertext);
    const aad = encoder.encode(`papyrus-vault-key-v1\n${accountId}`);
    let plain;
    try {
      plain = new Uint8Array(await crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: nonce, additionalData: aad },
        wrappingKey,
        ciphertext,
      ));
    } catch {
      throw new Error('This backup could not be read safely.');
    }
    if (plain.byteLength !== 32) {
      throw new Error('This backup could not be read safely.');
    }
    return plain;
  }

  async function unlockWithRecoveryCode({
    storeOrigin,
    recoveryCode,
    label = 'Browser Web',
    fetchImpl = (...args) => globalThis.fetch(...args),
    recoveryCrypto = defaultVaultRecoveryCrypto,
  }) {
    const base = String(storeOrigin || '').replace(/\/+$/, '');
    const secret = await parseRecoveryCode(recoveryCode);
    let keys;
    let challenge = null;
    let useHybrid = false;
    try {
      keys = await deriveRecoveryKeys(secret);
      const tryChallenge = async (accessPublicKey) => {
        const chRes = await fetchImpl(`${base}/v1/vaults/restore/challenge`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ access_public_key: accessPublicKey }),
        });
        const chData = await chRes.json().catch(() => ({}));
        return { chRes, chData };
      };
      if (recoveryCrypto && typeof recoveryCrypto.accessKey === 'function' && typeof recoveryCrypto.signDevice === 'function') {
        const v2Key = await recoveryCrypto.accessKey(secret);
        const v2Attempt = await tryChallenge(v2Key);
        if (v2Attempt.chRes.ok) {
          challenge = v2Attempt.chData;
          useHybrid = true;
        } else if (v2Attempt.chData.error !== 'vault_missing') {
          throw new Error(v2Attempt.chData.message || v2Attempt.chData.error || `Recovery challenge failed (${v2Attempt.chRes.status})`);
        }
      }
      if (!challenge) {
        // Earmarked for future removal (#2261): legacy 32-byte v1 Vault recovery fallback.
        const v1Attempt = await tryChallenge(keys.accessPublicKey);
        if (!v1Attempt.chRes.ok) {
          if (v1Attempt.chData.error === 'vault_missing') {
            throw new Error('This code does not open a Vault.');
          }
          throw new Error(v1Attempt.chData.message || v1Attempt.chData.error || `Recovery challenge failed (${v1Attempt.chRes.status})`);
        }
        challenge = v1Attempt.chData;
      }
      const accountId = challenge.account_id;
      const nonce = challenge.nonce;
      const canonicalOrigin = new URL(base).origin;
      const proofBody = { nonce, label };
      if (useHybrid) {
        const signed = await recoveryCrypto.signDevice(secret, canonicalOrigin, accountId, nonce);
        proofBody.alg = signed.alg;
        proofBody.signature = signed.signature;
        proofBody.pq_signature = signed.pqSignature;
      } else {
        const proofMsg = encoder.encode(`papyrus-vault-recovery-device-v1\n${canonicalOrigin}\n${accountId}\n${nonce}`);
        const sigBytes = new Uint8Array(await crypto.subtle.sign('Ed25519', keys.accessSigningKey, proofMsg));
        proofBody.signature = toBase64Url(sigBytes);
      }
      const unlockRes = await fetchImpl(`${base}/v1/vaults/${encodeURIComponent(accountId)}/recovery/device`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(proofBody),
      });
      const unlockData = await unlockRes.json().catch(() => ({}));
      if (!unlockRes.ok) {
        throw new Error(unlockData.message || unlockData.error || `Recovery unlock failed (${unlockRes.status})`);
      }
      const masterKeyBytes = await unwrapVaultKey(unlockData.wrapped_key, keys.wrappingKey, accountId);
      let bin = '';
      for (let i = 0; i < masterKeyBytes.length; i += 1) bin += String.fromCharCode(masterKeyBytes[i]);
      const vaultMasterKeyB64 = btoa(bin);
      masterKeyBytes.fill(0);
      return {
        accountId: unlockData.account_id || accountId,
        deviceToken: unlockData.device_token,
        vaultMasterKeyB64,
      };
    } finally {
      secret.fill(0);
    }
  }

  async function approvePairing({
    storeOrigin,
    deviceToken,
    shortCode,
    secretBundle,
    fetchImpl = (...args) => globalThis.fetch(...args),
    pairingCrypto = null,
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const parsed = parsePairingInput(shortCode);
    if (!parsed.pkCommit) {
      throw new Error('Manual pairing codes require 6-digit SAS verification before approving (scan the QR code with #pk= commitment, or run beginPairingSas + completePairingSas).');
    }
    const lookupRes = await fetchImpl(`${base}/v1/vaults/pair/code/${encodeURIComponent(parsed.shortCode)}`, {
      method: 'GET',
      headers: { Authorization: `Bearer ${deviceToken}` },
    });
    const lookup = await lookupRes.json();
    if (!lookupRes.ok) throw new Error(lookup.message || lookup.error || `Pairing code lookup failed (${lookupRes.status})`);

    const actualCommit = await pkCommitment(lookup.requester_public_key);
    if (!constantTimeEqualStr(actualCommit, parsed.pkCommit)) {
      throw new Error('Pairing public key did not match the QR code. Possible tampering — pairing cancelled.');
    }

    if (!isHybridRequesterKey(lookup.requester_public_key)) {
      throw new Error('Requester pairing key is invalid.');
    }
    const cryptoImpl = pairingCrypto || defaultPairingCrypto;
    if (!cryptoImpl || typeof cryptoImpl.seal !== 'function') {
      throw new Error('Post-quantum pairing WASM core is not initialized.');
    }
    const sealed = await cryptoImpl.seal({
      pairId: lookup.pair_id,
      shortCode: lookup.short_code,
      requesterPublicKey: lookup.requester_public_key,
      payloadB64: bytesToBase64(encoder.encode(JSON.stringify(secretBundle))),
    });
    const approverPub = sealed.approverPublicKey;
    const wrapped = sealed.envelope;

    const appRes = await fetchImpl(`${base}/v1/vaults/pair/approve`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${deviceToken}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({
        pair_id: lookup.pair_id,
        short_code: lookup.short_code,
        approver_public_key: approverPub,
        encrypted_payload: wrapped,
      }),
    });
    const approved = await appRes.json();
    if (!appRes.ok) throw new Error(approved.message || approved.error || `Pairing approval failed (${appRes.status})`);
    return approved;
  }

  async function beginPairingSas({
    storeOrigin,
    deviceToken,
    shortCode,
    fetchImpl = (...args) => globalThis.fetch(...args),
    pollTimeoutMs = 15000,
    pollIntervalMs = 100,
    pairingCrypto = null,
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const parsed = parsePairingInput(shortCode);
    const lookupRes = await fetchImpl(`${base}/v1/vaults/pair/code/${encodeURIComponent(parsed.shortCode)}`, {
      method: 'GET',
      headers: { Authorization: `Bearer ${deviceToken}` },
    });
    const lookup = await lookupRes.json();
    if (!lookupRes.ok) throw new Error(lookup.message || lookup.error || `Pairing code lookup failed (${lookupRes.status})`);

    if (!isHybridRequesterKey(lookup.requester_public_key)) {
      throw new Error('Requester pairing key is invalid.');
    }
    const cryptoImpl = pairingCrypto || defaultPairingCrypto;
    if (!cryptoImpl || typeof cryptoImpl.encapsulate !== 'function') {
      throw new Error('Post-quantum pairing WASM core is not initialized.');
    }
    const version = 2;
    const encap = await cryptoImpl.encapsulate(lookup.requester_public_key);
    const approverPublicKey = encap.approverPublicKey;
    const approverPrivateKey = null;
    const approverNonce = toBase64Url(crypto.getRandomValues(new Uint8Array(16)));
    const sasCommit = await computeSasCommit(
      lookup.pair_id,
      lookup.short_code,
      lookup.requester_public_key,
      approverPublicKey,
      approverNonce,
    );

    const commitRes = await fetchImpl(`${base}/v1/vaults/pair/sas-commit`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${deviceToken}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({
        pair_id: lookup.pair_id,
        short_code: lookup.short_code,
        approver_public_key: approverPublicKey,
        sas_commit: sasCommit,
      }),
    });
    const commitData = await commitRes.json();
    if (!commitRes.ok) throw new Error(commitData.message || commitData.error || `SAS commit failed (${commitRes.status})`);

    const deadline = Date.now() + pollTimeoutMs;
    let requesterNonce = null;
    while (Date.now() <= deadline) {
      const sasRes = await fetchImpl(`${base}/v1/vaults/pair/sas/${encodeURIComponent(lookup.pair_id)}`, {
        method: 'GET',
        headers: { Authorization: `Bearer ${deviceToken}` },
      });
      const sasData = await sasRes.json();
      if (!sasRes.ok) throw new Error(sasData.message || sasData.error || `SAS status failed (${sasRes.status})`);
      if (sasData.requester_nonce) {
        requesterNonce = sasData.requester_nonce;
        break;
      }
      await new Promise((r) => setTimeout(r, pollIntervalMs));
    }
    if (!requesterNonce) {
      throw new Error('The other device did not respond to the verification handshake in time. Try again.');
    }

    const revealRes = await fetchImpl(`${base}/v1/vaults/pair/sas-reveal`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${deviceToken}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({
        pair_id: lookup.pair_id,
        short_code: lookup.short_code,
        approver_nonce: approverNonce,
      }),
    });
    const revealData = await revealRes.json();
    if (!revealRes.ok) throw new Error(revealData.message || revealData.error || `SAS reveal failed (${revealRes.status})`);

    const sasCode = await computeSasCode(
      lookup.pair_id,
      lookup.short_code,
      lookup.requester_public_key,
      approverPublicKey,
      requesterNonce,
      approverNonce,
    );
    return {
      version,
      encap,
      pairId: lookup.pair_id,
      shortCode: lookup.short_code,
      requesterPublicKey: lookup.requester_public_key,
      requesterLabel: lookup.requester_label,
      approverPublicKey,
      approverPrivateKey,
      sasCode,
      expiresMs: lookup.expires_ms,
    };
  }

  async function completePairingSas({
    storeOrigin,
    deviceToken,
    sasSession,
    secretBundle,
    fetchImpl = (...args) => globalThis.fetch(...args),
    pairingCrypto = null,
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const cryptoImpl = pairingCrypto || defaultPairingCrypto;
    if (!cryptoImpl || typeof cryptoImpl.seal !== 'function') {
      throw new Error('Post-quantum pairing WASM core is not initialized.');
    }
    if (!sasSession?.encap) {
      throw new Error('Pairing session missing hybrid encapsulation.');
    }
    const sealed = await cryptoImpl.seal({
      pairId: sasSession.pairId,
      shortCode: sasSession.shortCode,
      requesterPublicKey: sasSession.requesterPublicKey,
      payloadB64: bytesToBase64(encoder.encode(JSON.stringify(secretBundle))),
      approverPublicKey: sasSession.approverPublicKey,
      epk: sasSession.encap.epk,
      kemCt: sasSession.encap.kemCt,
      sharedSecret: sasSession.encap.sharedSecret,
    });
    const wrapped = sealed.envelope;
    const appRes = await fetchImpl(`${base}/v1/vaults/pair/approve`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${deviceToken}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({
        pair_id: sasSession.pairId,
        short_code: sasSession.shortCode,
        approver_public_key: sasSession.approverPublicKey,
        encrypted_payload: wrapped,
      }),
    });
    const approved = await appRes.json();
    if (!appRes.ok) throw new Error(approved.message || approved.error || `Pairing approval failed (${appRes.status})`);
    return approved;
  }

  async function pollAndClaimPairing({
    storeOrigin,
    pairingSession,
    fetchImpl = (...args) => globalThis.fetch(...args),
    pairingCrypto = null,
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const res = await fetchImpl(`${base}/v1/vaults/pair/${encodeURIComponent(pairingSession.pairId)}`, {
      method: 'GET',
      headers: { 'X-Papyrus-Pair-Claim': pairingSession.claimSecret },
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Pairing claim failed (${res.status})`);
    if (data.status === 'pending') return { status: 'pending', expiresMs: data.expires_ms };

    if (data.status === 'sas_commit') {
      pairingSession.approverPublicKey = data.approver_public_key;
      pairingSession.sasCommit = data.sas_commit;
      const nonceRes = await fetchImpl(`${base}/v1/vaults/pair/${encodeURIComponent(pairingSession.pairId)}/sas-nonce`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          'X-Papyrus-Pair-Claim': pairingSession.claimSecret,
        },
        body: JSON.stringify({ requester_nonce: pairingSession.requesterNonce }),
      });
      const nonceData = await nonceRes.json();
      if (!nonceRes.ok) throw new Error(nonceData.message || nonceData.error || `SAS nonce failed (${nonceRes.status})`);
      return { status: 'sas_commit', expiresMs: data.expires_ms };
    }

    if (data.status === 'sas_verify') {
      if (
        !pairingSession.approverPublicKey
        || !constantTimeEqualStr(data.approver_public_key, pairingSession.approverPublicKey)
      ) {
        throw new Error('Pairing verification key changed unexpectedly.');
      }
      const expectedCommit = await computeSasCommit(
        pairingSession.pairId,
        pairingSession.shortCode,
        pairingSession.requesterPublicKey,
        data.approver_public_key,
        data.approver_nonce,
      );
      if (!constantTimeEqualStr(expectedCommit, data.sas_commit)) {
        throw new Error('Pairing verification commitment did not match. Possible tampering — pairing cancelled.');
      }
      const sasCode = await computeSasCode(
        pairingSession.pairId,
        pairingSession.shortCode,
        pairingSession.requesterPublicKey,
        data.approver_public_key,
        pairingSession.requesterNonce,
        data.approver_nonce,
      );
      pairingSession.sasCode = sasCode;
      return { status: 'sas_verify', sasCode, expiresMs: data.expires_ms };
    }

    if (
      pairingSession.approverPublicKey
      && !constantTimeEqualStr(data.approver_public_key, pairingSession.approverPublicKey)
    ) {
      throw new Error('Pairing verification key mismatch on final payload.');
    }

    const envelope = JSON.parse(data.encrypted_payload);
    if (!envelope || envelope.v !== 2 || envelope.suite !== PAIRING_SUITE_XWING_V1) {
      throw new Error('Pairing payload violated post-quantum v2 envelope policy.');
    }
    const cryptoImpl = pairingCrypto || defaultPairingCrypto;
    if (!cryptoImpl || typeof cryptoImpl.open !== 'function') {
      throw new Error('Post-quantum pairing WASM core is not initialized.');
    }
    const payloadB64 = await cryptoImpl.open({
      pairId: pairingSession.pairId,
      shortCode: pairingSession.shortCode,
      secretSeed: pairingSession.secretSeed,
      approverPublicKey: data.approver_public_key,
      envelope: data.encrypted_payload,
    });
    const plainBytes = base64ToBytes(payloadB64);
    return {
      status: 'approved',
      accountId: data.account_id,
      deviceToken: data.device_token,
      secretBundle: JSON.parse(decoder.decode(plainBytes)),
    };
  }

  async function claimHandoff() {
    throw new Error('Direct #connect= browser handoff has been retired. Pair using short-code or QR commitment pairing.');
  }

  async function listDevices({
    storeOrigin,
    deviceToken,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const base = String(storeOrigin || '').replace(/\/+$/, '');
    const res = await fetchImpl(`${base}/v1/vaults/devices`, {
      method: 'GET',
      headers: { Authorization: `Bearer ${deviceToken}` },
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Connected devices fetch failed (${res.status})`);
    return Array.isArray(data.devices) ? data.devices : [];
  }

  async function revokeDevice({
    storeOrigin,
    deviceToken,
    deviceId,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const base = String(storeOrigin || '').replace(/\/+$/, '');
    const res = await fetchImpl(`${base}/v1/vaults/devices/${encodeURIComponent(deviceId)}`, {
      method: 'DELETE',
      headers: { Authorization: `Bearer ${deviceToken}` },
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `Device revoke failed (${res.status})`);
    return data;
  }

  function create({
    storeOrigin,
    accountId,
    getDeviceToken,
    masterKeyBytes = null,
    deviceLabel = 'Browser',
    providerKeySyncEnabled = true,
    initialRecordSeqs = null,
    onRecordSeqChange = () => {},
    fetchImpl = (...args) => globalThis.fetch(...args),
    debounceMs = WORKING_SYNC_DEBOUNCE_MS,
    onStateChange = () => {},
    onConflict = () => {},
  } = {}) {
    if (!storeOrigin || !accountId || typeof getDeviceToken !== 'function') {
      throw new Error('storeOrigin, accountId, and getDeviceToken are required');
    }
    assertMasterKeyBytes(masterKeyBytes);
    const base = storeOrigin.replace(/\/+$/, '');
    const SESSION_REFRESH_SKEW_MS = 60000;
    let writerMode = 'unopened'; // 'unopened' | 'writer' | 'handover_required' | 'read_only'
    let sessionToken = null;
    let sessionExpiresMs = 0;
    let sessionOpeningPromise = null;
    let lastCommittedSignature = null;
    let generationSeq = 0;
    let lastGenerationCreatedMs = 0;
    let pendingEntries = null;
    let debounceTimer = null;
    let pollTimer = null;
    let handoverDetail = null;
    let syncProviderKeys = Boolean(providerKeySyncEnabled);
    const recordSeqs = Object.assign(Object.create(null), initialRecordSeqs || {});

    function noteRecordSeq(recordKey, seq) {
      const n = Number(seq || 0);
      if (!Number.isFinite(n) || n < 1) return;
      const prev = Number(recordSeqs[recordKey] || 0);
      if (n > prev) {
        recordSeqs[recordKey] = n;
        try {
          onRecordSeqChange(recordKey, n, { ...recordSeqs });
        } catch (_) {}
      }
    }

    function setWriterMode(next, detail = null) {
      writerMode = next;
      handoverDetail = detail;
      onStateChange({ mode: writerMode, detail: handoverDetail });
    }

    async function storeFetch(path, init = {}) {
      const headers = new Headers(init.headers || {});
      const token = init.useSessionToken ? sessionToken : getDeviceToken();
      headers.set('Authorization', `Bearer ${token}`);
      return fetchImpl(`${base}${path}`, { ...init, headers });
    }

    async function openSession() {
      const res = await storeFetch('/v1/vaults/session', { method: 'POST' });
      const data = await res.json().catch(() => ({}));
      if (res.status === 409 && data.error === 'vault_kept_elsewhere') {
        sessionToken = null;
        sessionExpiresMs = 0;
        setWriterMode('handover_required', data);
        return { ok: false, code: 'vault_kept_elsewhere', mode: writerMode };
      }
      if (!res.ok) {
        sessionToken = null;
        sessionExpiresMs = 0;
        throw new Error(data.message || data.error || `Vault session open failed (${res.status})`);
      }
      sessionToken = data.session || data.session_token || null;
      sessionExpiresMs = Number(data.expires_ms || 0);
      if (data.writer === false || data.writer_elsewhere === true) {
        setWriterMode('handover_required', data);
        return { ok: true, mode: writerMode, writer: false };
      }
      setWriterMode('writer', null);
      return { ok: true, mode: writerMode, writer: true };
    }

    async function ensureSession({ forceRefresh = false } = {}) {
      const expiredOrExpiring = sessionExpiresMs > 0 && Date.now() >= (sessionExpiresMs - SESSION_REFRESH_SKEW_MS);
      if (!forceRefresh && sessionToken && !expiredOrExpiring) {
        return sessionToken;
      }
      if (!sessionOpeningPromise) {
        sessionOpeningPromise = openSession().finally(() => {
          sessionOpeningPromise = null;
        });
      }
      await sessionOpeningPromise;
      return sessionToken;
    }

    async function storeSessionFetch(path, init = {}) {
      await ensureSession();
      const firstRes = await storeFetch(path, { ...init, useSessionToken: true });
      if (firstRes.status !== 401) {
        return firstRes;
      }
      sessionToken = null;
      sessionExpiresMs = 0;
      await ensureSession({ forceRefresh: true });
      return storeFetch(path, { ...init, useSessionToken: true });
    }

    async function takeOverWriter() {
      const res = await storeFetch(`/v1/vaults/${accountId}/writer`, {
        method: 'POST',
        useSessionToken: true,
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        throw new Error(data.message || data.error || `Writer handover failed (${res.status})`);
      }
      setWriterMode('writer', null);
      return { ok: true, mode: writerMode, writer: true };
    }

    function stayReadOnly() {
      if (debounceTimer) {
        clearTimeout(debounceTimer);
        debounceTimer = null;
      }
      pendingEntries = null;
      setWriterMode('read_only', handoverDetail);
      return { ok: true, mode: writerMode };
    }

    async function flushNow() {
      if (debounceTimer) {
        clearTimeout(debounceTimer);
        debounceTimer = null;
      }
      if (writerMode !== 'writer') {
        return { committed: false, skipped: writerMode };
      }
      assertMasterKeyBytes(masterKeyBytes);
      const entries = filterSyncableEntries(pendingEntries || []);
      pendingEntries = null;
      const prepared = [];
      for (const entry of entries) {
        const bytes = entry.bytes instanceof Uint8Array
          ? entry.bytes
          : encoder.encode(String(entry.bytes ?? ''));
        const chunkId = await vaultChunkId(masterKeyBytes, bytes);
        const sealed = await sealVaultChunk(masterKeyBytes, chunkId, bytes);
        prepared.push({ ...entry, bytes, sealed, chunkId });
      }
      const walkSig = encodeWalkSignature(prepared);
      if (walkSig === lastCommittedSignature) {
        return { committed: false, skipped: 'unchanged' };
      }

      const chunkIds = prepared.map((e) => e.chunkId);
      const missingRes = await storeFetch(`/v1/vaults/${accountId}/chunks/missing`, {
        method: 'POST',
        useSessionToken: true,
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ids: chunkIds }),
      });
      if (missingRes.status === 409) {
        const problem = await missingRes.json().catch(() => ({}));
        if (problem.error === 'vault_kept_elsewhere') {
          setWriterMode('handover_required', problem);
          return { committed: false, code: 'vault_kept_elsewhere' };
        }
      }
      if (!missingRes.ok) {
        throw new Error(`Chunk check failed (${missingRes.status})`);
      }
      const missingData = await missingRes.json();
      const missingSet = new Set(missingData.missing || []);
      for (const item of prepared) {
        if (!missingSet.has(item.chunkId)) continue;
        const putRes = await storeFetch(`/v1/vaults/${accountId}/chunks/${item.chunkId}`, {
          method: 'PUT',
          useSessionToken: true,
          body: item.sealed,
        });
        if (!putRes.ok) {
          throw new Error(`Chunk upload failed (${putRes.status})`);
        }
      }

      const generationId = randomId16();
      generationSeq += 1;
      lastGenerationCreatedMs = Math.max(Date.now(), lastGenerationCreatedMs);
      const manifestObj = {
        format: 'papyrus-web-working-manifest-v1',
        generation_id: generationId,
        generation_seq: generationSeq,
        created_ms: lastGenerationCreatedMs,
        entries: prepared.map((item) => ({
          path: item.path,
          chunk_id: item.chunkId,
          size: item.bytes.byteLength,
          read_only_shield: Boolean(item.readOnlyOnWeb),
        })),
      };
      const sealedManifestBytes = await sealVaultManifest(masterKeyBytes, accountId, generationId, manifestObj);
      const commitRes = await storeFetch(`/v1/vaults/${accountId}/generations`, {
        method: 'POST',
        useSessionToken: true,
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          generation_id: generationId,
          chunk_ids: chunkIds,
          manifest: toBase64Url(sealedManifestBytes),
        }),
      });
      const commitBody = await commitRes.json().catch(() => ({}));
      if (commitRes.status === 409 && commitBody.error === 'vault_kept_elsewhere') {
        setWriterMode('handover_required', commitBody);
        return { committed: false, code: 'vault_kept_elsewhere' };
      }
      if (!commitRes.ok) {
        throw new Error(commitBody.message || commitBody.error || `Generation commit failed (${commitRes.status})`);
      }
      lastCommittedSignature = walkSig;
      return { committed: true, generation: commitBody, entriesCount: prepared.length };
    }

    function notifyLocalChange(entries) {
      if (writerMode !== 'writer') {
        return { scheduled: false, skipped: writerMode };
      }
      pendingEntries = filterSyncableEntries(entries);
      if (debounceTimer) clearTimeout(debounceTimer);
      debounceTimer = setTimeout(() => {
        flushNow().catch(() => {});
      }, debounceMs);
      return { scheduled: true, count: pendingEntries.length };
    }

    // ---- Issue #1952: Per-document concurrent sync records ---------------

    async function encodePayload(recordKey, rawPayload, seq = 1) {
      assertMasterKeyBytes(masterKeyBytes);
      const plainBytes = rawPayload instanceof Uint8Array
        ? rawPayload
        : encoder.encode(typeof rawPayload === 'string' ? rawPayload : JSON.stringify(rawPayload));
      return sealSyncRecordV3(masterKeyBytes, accountId, recordKey, seq, plainBytes);
    }

    async function decodePayload(recordKey, storedBytes, minSeq = 1) {
      assertMasterKeyBytes(masterKeyBytes);
      const bytes = storedBytes instanceof Uint8Array ? storedBytes : new Uint8Array(storedBytes);
      return openSyncRecordV3(masterKeyBytes, accountId, recordKey, bytes, { minSeq });
    }

    async function pullIndex({ since = 0, prefix = '', localRevisions = {} } = {}) {
      const params = new URLSearchParams();
      if (since > 0) params.set('since', String(since));
      if (prefix) params.set('prefix', prefix);
      const q = params.toString();
      const res = await storeSessionFetch(`/v1/vaults/${accountId}/records${q ? `?${q}` : ''}`, {
        method: 'GET',
      });
      const data = await res.json();
      if (!res.ok) throw new Error(data.message || data.error || `Record index pull failed (${res.status})`);
      const plan = planIndexHydration(data.records || [], localRevisions, {
        providerKeySyncEnabled: syncProviderKeys,
      });
      return { records: data.records || [], plan };
    }

    async function hydrateRecord(recordKey, { asJson = false, minSeq = null } = {}) {
      const res = await storeSessionFetch(`/v1/vaults/${accountId}/records/${recordKey}`, {
        method: 'GET',
      });
      if (res.status === 404) return null;
      if (!res.ok) {
        const problem = await res.json().catch(() => ({}));
        throw new Error(problem.message || problem.error || `Record hydrate failed (${res.status})`);
      }
      const raw = new Uint8Array(await res.arrayBuffer());
      const floor = Math.max(1, Number(minSeq || 0), Number(recordSeqs[recordKey] || 0));
      const opened = await decodePayload(recordKey, raw, floor);
      noteRecordSeq(recordKey, opened.seq);
      const etag = res.headers.get('etag');
      const updatedMs = Number(res.headers.get('x-papyrus-record-updated-ms') || 0);
      return {
        key: recordKey,
        seq: opened.seq,
        revision: etag ? etag.replace(/^"|"$/g, '') : null,
        updatedMs,
        bytes: opened.bytes,
        data: asJson ? JSON.parse(decoder.decode(opened.bytes)) : null,
      };
    }

    async function pushRecord(recordKey, payload, { expectedRevision = null } = {}) {
      if (recordKey === 'provider-keys' && !syncProviderKeys) {
        return { ok: true, skipped: 'provider_key_sync_disabled' };
      }
      const nextSeq = Number(recordSeqs[recordKey] || 0) + 1;
      const bodyBytes = await encodePayload(recordKey, payload, nextSeq);
      const headers = { 'Content-Type': 'application/octet-stream' };
      if (expectedRevision !== null) {
        headers['If-Match'] = expectedRevision === '*'
          ? '*'
          : `"${String(expectedRevision).replace(/^"|"$/g, '')}"`;
      }
      const res = await storeSessionFetch(`/v1/vaults/${accountId}/records/${recordKey}`, {
        method: 'PUT',
        headers,
        body: bodyBytes,
      });
      const data = await res.json().catch(() => ({}));
      if (res.status === 412) {
        return {
          ok: false,
          conflict: true,
          currentRevision: data.current_revision || null,
          updatedMs: data.updated_ms || 0,
        };
      }
      if (!res.ok) {
        throw new Error(data.message || data.error || `Record push failed (${res.status})`);
      }
      noteRecordSeq(recordKey, nextSeq);
      return { ok: true, conflict: false, seq: nextSeq, ...data };
    }

    async function deleteRecord(recordKey, { expectedRevision = null } = {}) {
      const headers = {};
      if (expectedRevision !== null) {
        headers['If-Match'] = expectedRevision === '*'
          ? '*'
          : `"${String(expectedRevision).replace(/^"|"$/g, '')}"`;
      }
      const res = await storeSessionFetch(`/v1/vaults/${accountId}/records/${recordKey}`, {
        method: 'DELETE',
        headers,
      });
      if (res.status === 404) return { ok: true, deleted: false };
      const data = await res.json().catch(() => ({}));
      if (res.status === 412) return { ok: false, conflict: true, currentRevision: data.current_revision || null };
      if (!res.ok) throw new Error(data.message || data.error || `Record delete failed (${res.status})`);
      return { ok: true, ...data };
    }

    async function docRecordKeys(docId) {
      const slot = await opaqueDocRecordSlot(masterKeyBytes, accountId, docId);
      return {
        slot,
        metaKey: `doc/${slot}/meta`,
        bodyKey: `doc/${slot}/body`,
        searchKey: `doc/${slot}/search`,
      };
    }

    async function hydrateDocumentBody(
      slot,
      bodyKey,
      { expectedBodyHash = null, bodyChunked = false, minSeq = null } = {},
    ) {
      const bodyH = await hydrateRecord(bodyKey, { minSeq });
      if (!bodyH) return null;
      if (!bodyChunked) {
        if (expectedBodyHash) {
          await verifyLinkedBodyHash(expectedBodyHash, bodyH.bytes);
        }
        return bodyH;
      }
      const manifest = decodeChunkedBodyManifest(slot, expectedBodyHash, bodyH.bytes);
      const chunkPayloads = [];
      for (const chunk of manifest.chunks) {
        const chunkH = await hydrateRecord(chunk.key);
        if (!chunkH) {
          throw new Error(`Missing synced body chunk ${chunk.key}`);
        }
        chunkPayloads.push(chunkH.bytes);
      }
      const bytes = await reassembleChunkedBody(manifest, chunkPayloads);
      return { ...bodyH, bytes };
    }

    async function pushDocumentBody(
      slot,
      bodyKey,
      bodyStr,
      {
        expectedRevision = null,
        inlineMaxBytes = SYNC_BODY_INLINE_MAX_BYTES,
        chunkBytes = SYNC_BODY_CHUNK_BYTES,
      } = {},
    ) {
      const bodyBytes = toUint8(bodyStr);
      if (bodyBytes.byteLength <= inlineMaxBytes) {
        const res = await pushRecord(bodyKey, bodyBytes, { expectedRevision });
        return { ...res, bodyChunked: false };
      }
      const { manifest, payloads } = await splitBodyIntoChunks(slot, bodyBytes, chunkBytes);
      for (const item of payloads) {
        await pushRecord(item.key, item.bytes);
      }
      const manifestBytes = encodeChunkedBodyManifest(manifest);
      const res = await pushRecord(bodyKey, manifestBytes, { expectedRevision });
      return { ...res, bodyChunked: true };
    }

    async function pushDerivedSearchRecord(searchKey, docId, title, bodyHtml, expectedRevision = null) {
      const payload = buildDocSearchRecord(docId, title, bodyHtml);
      if (encoder.encode(JSON.stringify(payload)).byteLength > SYNC_RECORD_MAX_PLAINTEXT_BYTES) {
        return null;
      }
      let res = await pushRecord(searchKey, payload, { expectedRevision: expectedRevision || '*' }).catch(() => null);
      if (res && res.conflict) {
        res = await pushRecord(searchKey, payload, { expectedRevision: '*' }).catch(() => null);
      }
      return res?.ok ? (res.revision || null) : null;
    }

    async function syncDocumentWithConflictCopy({
      docId,
      meta,
      bodyHtml,
      expectedMetaRevision = null,
      expectedBodyRevision = null,
      expectedSearchRevision = null,
      inlineMaxBytes = SYNC_BODY_INLINE_MAX_BYTES,
      chunkBytes = SYNC_BODY_CHUNK_BYTES,
    }) {
      const { slot, metaKey, bodyKey, searchKey } = await docRecordKeys(docId);
      const { body_html: _omitBodyHtml, ...metaWithoutBody } = (meta && typeof meta === 'object') ? meta : {};
      const bodyStr = String(bodyHtml ?? '');
      const bodyHash = await sha256Hex(bodyStr);
      // Upload body/chunks before meta so a failed body write never leaves an
      // orphaned remote meta record without a body.
      const bodyRes = await pushDocumentBody(slot, bodyKey, bodyStr, {
        expectedRevision: expectedBodyRevision,
        inlineMaxBytes,
        chunkBytes,
      });
      if (!bodyRes.conflict) {
        const metaPayload = {
          ...metaWithoutBody,
          id: docId,
          body_hash: bodyHash,
          ...(bodyRes.bodyChunked ? { body_chunked: true } : {}),
        };
        const metaRes = await pushRecord(metaKey, metaPayload, { expectedRevision: expectedMetaRevision });
        if (!metaRes.conflict) {
          const searchRevision = await pushDerivedSearchRecord(
            searchKey,
            docId,
            metaPayload.title || '',
            bodyStr,
            expectedSearchRevision,
          );
          return {
            ok: true,
            conflictCopy: null,
            metaKey,
            bodyKey,
            searchKey,
            bodyChunked: bodyRes.bodyChunked,
            metaRevision: metaRes.revision,
            bodyRevision: bodyRes.revision,
            searchRevision,
          };
        }
      }

      // Collision (412): keep remote at original docId, verify linked body_hash, and save local work cleanly as sibling conflict copy.
      const remoteMeta = await hydrateRecord(metaKey, { asJson: true });
      const remoteBody = await hydrateDocumentBody(slot, bodyKey, {
        expectedBodyHash: remoteMeta?.data?.body_hash,
        bodyChunked: Boolean(remoteMeta?.data?.body_chunked),
      });
      await verifyLinkedBodyHash(remoteMeta?.data?.body_hash, remoteBody?.bytes || new Uint8Array(0));
      const spec = buildConflictCopySpec(docId, meta?.title || remoteMeta?.data?.title, deviceLabel);
      const conflictKeys = await docRecordKeys(spec.docId);
      const copyBodyRes = await pushDocumentBody(conflictKeys.slot, conflictKeys.bodyKey, bodyStr, {
        inlineMaxBytes,
        chunkBytes,
      });
      const copyMeta = {
        ...metaWithoutBody,
        id: spec.docId,
        title: spec.title,
        body_hash: bodyHash,
        ...(copyBodyRes.bodyChunked ? { body_chunked: true } : {}),
        conflict_of: docId,
      };
      const copyMetaRes = await pushRecord(conflictKeys.metaKey, copyMeta);
      const copySearchRevision = await pushDerivedSearchRecord(
        conflictKeys.searchKey,
        spec.docId,
        copyMeta.title,
        bodyStr,
        '*',
      );
      onConflict({ docId, conflictDocId: spec.docId, title: spec.title, notice: spec.notice });
      return {
        ok: true,
        metaKey,
        bodyKey,
        searchKey,
        conflictCopy: {
          ...spec,
          metaKey: conflictKeys.metaKey,
          bodyKey: conflictKeys.bodyKey,
          searchKey: conflictKeys.searchKey,
          bodyChunked: copyBodyRes.bodyChunked,
          metaRevision: copyMetaRes.revision,
          bodyRevision: copyBodyRes.revision,
          searchRevision: copySearchRevision,
        },
        remote: {
          meta: remoteMeta?.data || null,
          metaRevision: remoteMeta?.revision || null,
          bodyHtml: remoteBody ? decoder.decode(remoteBody.bytes) : '',
          bodyRevision: remoteBody?.revision || null,
        },
      };
    }

    function setProviderKeySyncEnabled(next) {
      syncProviderKeys = Boolean(next);
    }

    function startFocusAndPollSync({
      intervalMs = DEFAULT_POLL_INTERVAL_MS,
      getLocalRevisions = null,
      runPull = null,
      onSync = () => {},
      onError = () => {},
    } = {}) {
      const trigger = async () => {
        if (typeof runPull === 'function') {
          return runPull();
        }
        const localRevisions = typeof getLocalRevisions === 'function' ? (getLocalRevisions() || {}) : {};
        const result = await pullIndex({ localRevisions });
        await onSync(result);
        return result;
      };
      const onFocus = () => {
        trigger().catch((err) => onError(err));
      };
      const onVis = () => {
        if (typeof document !== 'undefined' && document.visibilityState === 'visible') {
          trigger().catch((err) => onError(err));
        }
      };
      if (typeof globalThis.addEventListener === 'function') {
        globalThis.addEventListener('focus', onFocus);
      }
      if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
        document.addEventListener('visibilitychange', onVis);
      }
      pollTimer = setInterval(() => {
        trigger().catch((err) => onError(err));
      }, intervalMs);
      return {
        trigger,
        stop() {
          if (pollTimer) {
            clearInterval(pollTimer);
            pollTimer = null;
          }
          if (typeof globalThis.removeEventListener === 'function') {
            globalThis.removeEventListener('focus', onFocus);
          }
          if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
            document.removeEventListener('visibilitychange', onVis);
          }
        },
      };
    }

    async function signOutAndWipe({
      custody = null,
      clearOpfs = null,
      coordinator = null,
      closeCoordinator = null,
      dbName = 'papyrus-web-custody',
    } = {}) {
      destroy();
      let revoked = false;
      try {
        const res = await storeFetch('/v1/connect', { method: 'DELETE' });
        revoked = res.ok;
      } catch (_) {}
      sessionToken = null;
      sessionExpiresMs = 0;
      pendingEntries = null;
      lastCommittedSignature = null;
      try {
        const ls = globalThis.localStorage;
        if (ls) {
          ls.removeItem?.(`papyrus-web-vault-seq-v1:${accountId}`);
          ls.removeItem?.('papyrus-web-pk-sync');
          if (typeof ls.length === 'number' && typeof ls.key === 'function') {
            const keys = [];
            for (let i = 0; i < ls.length; i += 1) {
              const k = ls.key(i);
              if (typeof k === 'string' && (k.startsWith('papyrus-web-vault-seq-v1:') || k.startsWith('papyrus-web-vault-'))) {
                keys.push(k);
              }
            }
            for (const k of keys) ls.removeItem?.(k);
          }
        }
      } catch (_) {}
      try {
        const ss = globalThis.sessionStorage;
        if (ss) {
          ss.removeItem?.('papyrus-web-session-mode');
          ss.removeItem?.('papyrus-preview-store-key');
        }
      } catch (_) {}
      if (custody && typeof custody.deleteAll === 'function') {
        await custody.deleteAll();
      } else if (typeof indexedDB !== 'undefined' && typeof indexedDB.deleteDatabase === 'function') {
        await new Promise((resolveDel) => {
          const req = indexedDB.deleteDatabase(dbName);
          req.onsuccess = () => resolveDel();
          req.onerror = () => resolveDel();
          req.onblocked = () => resolveDel();
        });
      }
      if (typeof closeCoordinator === 'function') {
        await closeCoordinator().catch(() => {});
      } else if (coordinator && typeof coordinator.close === 'function') {
        await coordinator.close().catch(() => {});
      }
      if (typeof clearOpfs === 'function') {
        await clearOpfs();
      } else if (typeof navigator !== 'undefined' && navigator.storage?.getDirectory) {
        try {
          const rootDir = await navigator.storage.getDirectory();
          for await (const [name] of rootDir.entries()) {
            await rootDir.removeEntry(name, { recursive: true }).catch(() => {});
          }
        } catch (_) {}
      }
      return { signedOut: true, revoked };
    }

    function destroy() {
      if (debounceTimer) {
        clearTimeout(debounceTimer);
        debounceTimer = null;
      }
      if (pollTimer) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
    }

    return {
      get mode() {
        return writerMode;
      },
      get providerKeySyncEnabled() {
        return syncProviderKeys;
      },
      setProviderKeySyncEnabled,
      openSession,
      takeOverWriter,
      stayReadOnly,
      notifyLocalChange,
      flushNow,
      pullIndex,
      hydrateRecord,
      hydrateDocumentBody,
      pushRecord,
      pushDocumentBody,
      deleteRecord,
      docRecordKeys,
      syncDocumentWithConflictCopy,
      startFocusAndPollSync,
      signOutAndWipe,
      destroy,
    };
  }

  return {
    WORKING_SYNC_DEBOUNCE_MS,
    DEFAULT_POLL_INTERVAL_MS,
    SYNC_RECORD_MAX_PLAINTEXT_BYTES,
    SYNC_BODY_INLINE_MAX_BYTES,
    SYNC_BODY_CHUNK_BYTES,
    normalizedSettingSubpath,
    isVaultExcludedPath,
    isDesktopShieldMetadataPath,
    filterSyncableEntries,
    isIndexHydrationRecord,
    planIndexHydration,
    buildConflictCopySpec,
    extractSearchableText,
    buildDocSearchRecord,
    assertMasterKeyBytes,
    vaultChunkId,
    sealVaultChunk,
    openVaultChunk,
    sealVaultManifest,
    openVaultManifest,
    sha256Hex,
    verifyLinkedBodyHash,
    syncBodyChunkKey,
    splitBodyIntoChunks,
    encodeChunkedBodyManifest,
    decodeChunkedBodyManifest,
    reassembleChunkedBody,
    opaqueDocRecordSlot,
    sealSyncRecord,
    openSyncRecord,
    sealSyncRecordV3,
    openSyncRecordV3,
    parseShortCodeOrUri,
    parsePairingInput,
    pkCommitment,
    computeSasCommit,
    computeSasCode,
    parseRecoveryCode,
    deriveRecoveryKeys,
    unwrapVaultKey,
    unlockWithRecoveryCode,
    PAIRING_SUITE_XWING_V1,
    createWasmPairingCrypto,
    setDefaultPairingCrypto,
    createWasmVaultRecoveryCrypto,
    setDefaultVaultRecoveryCrypto,
    startPairing,
    approvePairing,
    beginPairingSas,
    completePairingSas,
    pollAndClaimPairing,
    claimHandoff,
    listDevices,
    revokeDevice,
    create,
  };
});
