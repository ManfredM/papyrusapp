// Papyrus Web Vault sync controller: supports both backwards-compatible
// snapshot handover AND Issue #1952 multi-computer per-document concurrent sync,
// automatic conflict copies, index-first hydration, opt-in encrypted provider-key
// sync, WebCrypto ECDH P-256 device pairing, focus/poll propagation, and
// sign-out wipe (REQ-PAP-445, REQ-PAP-446, DET-PAP-465, DET-PAP-468).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebVaultSync = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const WORKING_SYNC_DEBOUNCE_MS = 10000;
  const DEFAULT_POLL_INTERVAL_MS = 30000;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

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

  async function opaqueDocRecordSlot(masterKeyBytes, accountId, docId) {
    if (!masterKeyBytes) return String(docId || '');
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

  async function sealSyncRecord(masterKeyBytes, accountId, recordKey, plaintextBytes) {
    const aesKey = await deriveRecordAesKey(masterKeyBytes, accountId);
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`papyrus-sync-record-v2\0${accountId}\0${recordKey}`);
    const ct = await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: aad },
      aesKey,
      plaintextBytes instanceof Uint8Array ? plaintextBytes : encoder.encode(String(plaintextBytes ?? '')),
    );
    const out = new Uint8Array(12 + ct.byteLength);
    out.set(nonce, 0);
    out.set(new Uint8Array(ct), 12);
    return out;
  }

  async function openSyncRecord(masterKeyBytes, accountId, recordKey, sealedBytes) {
    const bytes = sealedBytes instanceof Uint8Array ? sealedBytes : new Uint8Array(sealedBytes);
    if (bytes.byteLength < 12) throw new Error('Corrupt encrypted sync record');
    const aesKey = await deriveRecordAesKey(masterKeyBytes, accountId);
    const nonce = bytes.subarray(0, 12);
    const ct = bytes.subarray(12);
    const aad = encoder.encode(`papyrus-sync-record-v2\0${accountId}\0${recordKey}`);
    const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: aad }, aesKey, ct);
    return new Uint8Array(plain);
  }

  // ---- Zero-knowledge ECDH P-256 device pairing (Issue #1952) -----------

  async function derivePairingKey(privateKey, peerRawPubKeyB64u, pairId) {
    const peerKey = await crypto.subtle.importKey(
      'raw',
      fromBase64Url(peerRawPubKeyB64u),
      { name: 'ECDH', namedCurve: 'P-256' },
      false,
      [],
    );
    const sharedBits = await crypto.subtle.deriveBits({ name: 'ECDH', public: peerKey }, privateKey, 256);
    const hkdfKey = await crypto.subtle.importKey('raw', sharedBits, 'HKDF', false, ['deriveKey']);
    return crypto.subtle.deriveKey(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: encoder.encode(`papyrus-device-pair-v1\0${pairId}`),
        info: encoder.encode('pairing-aes-gcm-256'),
      },
      hkdfKey,
      { name: 'AES-GCM', length: 256 },
      false,
      ['encrypt', 'decrypt'],
    );
  }

  async function startPairing({ storeOrigin, label = 'Browser device', fetchImpl = (...args) => globalThis.fetch(...args) }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const keyPair = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
    const pubRaw = new Uint8Array(await crypto.subtle.exportKey('raw', keyPair.publicKey));
    const requesterPublicKey = toBase64Url(pubRaw);
    const res = await fetchImpl(`${base}/v1/vaults/pair/start`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ requester_public_key: requesterPublicKey, label }),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Pairing start failed (${res.status})`);
    return {
      pairId: data.pair_id,
      shortCode: data.short_code,
      claimSecret: data.claim_secret,
      expiresMs: data.expires_ms,
      requesterPublicKey,
      privateKey: keyPair.privateKey,
    };
  }

  function parseShortCodeOrUri(raw) {
    let clean = String(raw || '').trim();
    if (/^papyrus-pair:\/\/v1\//i.test(clean)) {
      clean = clean.replace(/^papyrus-pair:\/\/v1\//i, '');
    }
    const alnum = clean.toUpperCase().replace(/[^0-9A-Z]/g, '');
    if (alnum.length === 8) return `${alnum.slice(0, 4)}-${alnum.slice(4)}`;
    return clean.toUpperCase();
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
  }) {
    const base = String(storeOrigin || '').replace(/\/+$/, '');
    const secret = await parseRecoveryCode(recoveryCode);
    let keys;
    try {
      keys = await deriveRecoveryKeys(secret);
    } finally {
      secret.fill(0);
    }
    const chRes = await fetchImpl(`${base}/v1/vaults/restore/challenge`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ access_public_key: keys.accessPublicKey }),
    });
    const chData = await chRes.json().catch(() => ({}));
    if (!chRes.ok) {
      if (chData.error === 'vault_missing') {
        throw new Error('This code does not open a Vault.');
      }
      throw new Error(chData.message || chData.error || `Recovery challenge failed (${chRes.status})`);
    }
    const accountId = chData.account_id;
    const nonce = chData.nonce;
    const proofMsg = encoder.encode(`papyrus-vault-restore-v1\n${accountId}\n${nonce}`);
    const sigBytes = new Uint8Array(await crypto.subtle.sign('Ed25519', keys.accessSigningKey, proofMsg));
    const unlockRes = await fetchImpl(`${base}/v1/vaults/${encodeURIComponent(accountId)}/recovery/device`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        nonce,
        signature: toBase64Url(sigBytes),
        label,
      }),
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
  }

  async function approvePairing({
    storeOrigin,
    deviceToken,
    shortCode,
    secretBundle,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const cleanCode = parseShortCodeOrUri(shortCode);
    const lookupRes = await fetchImpl(`${base}/v1/vaults/pair/code/${encodeURIComponent(cleanCode)}`, {
      method: 'GET',
      headers: { Authorization: `Bearer ${deviceToken}` },
    });
    const lookup = await lookupRes.json();
    if (!lookupRes.ok) throw new Error(lookup.message || lookup.error || `Pairing code lookup failed (${lookupRes.status})`);

    const approverPair = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
    const approverPub = toBase64Url(new Uint8Array(await crypto.subtle.exportKey('raw', approverPair.publicKey)));
    const aesKey = await derivePairingKey(approverPair.privateKey, lookup.requester_public_key, lookup.pair_id);
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const aad = encoder.encode(`papyrus-pair-payload-v1\0${lookup.pair_id}\0${lookup.short_code}`);
    const ct = await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv, additionalData: aad },
      aesKey,
      encoder.encode(JSON.stringify(secretBundle)),
    );
    const wrapped = JSON.stringify({
      v: 1,
      iv: toBase64Url(iv),
      ct: toBase64Url(new Uint8Array(ct)),
    });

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

  async function pollAndClaimPairing({
    storeOrigin,
    pairingSession,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const res = await fetchImpl(`${base}/v1/vaults/pair/${encodeURIComponent(pairingSession.pairId)}`, {
      method: 'GET',
      headers: { 'X-Papyrus-Pair-Claim': pairingSession.claimSecret },
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Pairing claim failed (${res.status})`);
    if (data.status === 'pending') return { status: 'pending', expiresMs: data.expires_ms };

    const envelope = JSON.parse(data.encrypted_payload);
    const aesKey = await derivePairingKey(
      pairingSession.privateKey,
      data.approver_public_key,
      pairingSession.pairId,
    );
    const aad = encoder.encode(`papyrus-pair-payload-v1\0${pairingSession.pairId}\0${pairingSession.shortCode}`);
    const plain = await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: fromBase64Url(envelope.iv), additionalData: aad },
      aesKey,
      fromBase64Url(envelope.ct),
    );
    return {
      status: 'approved',
      accountId: data.account_id,
      deviceToken: data.device_token,
      secretBundle: JSON.parse(decoder.decode(plain)),
    };
  }

  async function claimHandoff({
    storeOrigin,
    pairId,
    claimSecret,
    keyB64u,
    fetchImpl = (...args) => globalThis.fetch(...args),
  }) {
    const base = String(storeOrigin).replace(/\/+$/, '');
    const res = await fetchImpl(`${base}/v1/vaults/pair/${encodeURIComponent(pairId)}`, {
      method: 'GET',
      headers: { 'X-Papyrus-Pair-Claim': claimSecret },
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.message || data.error || `Handoff claim failed (${res.status})`);
    if (data.status !== 'approved' || !data.encrypted_payload || !data.device_token) {
      throw new Error('This connect link is invalid or already used.');
    }
    const envelope = JSON.parse(data.encrypted_payload);
    const key = await crypto.subtle.importKey(
      'raw',
      fromBase64Url(keyB64u),
      { name: 'AES-GCM', length: 256 },
      false,
      ['decrypt'],
    );
    const plain = await crypto.subtle.decrypt(
      {
        name: 'AES-GCM',
        iv: fromBase64Url(envelope.iv),
        additionalData: encoder.encode('papyrus-pair-handoff-v1'),
      },
      key,
      fromBase64Url(envelope.ct),
    );
    return {
      accountId: data.account_id,
      deviceToken: data.device_token,
      secretBundle: JSON.parse(decoder.decode(plain)),
    };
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
    fetchImpl = (...args) => globalThis.fetch(...args),
    debounceMs = WORKING_SYNC_DEBOUNCE_MS,
    onStateChange = () => {},
    onConflict = () => {},
  } = {}) {
    if (!storeOrigin || !accountId || typeof getDeviceToken !== 'function') {
      throw new Error('storeOrigin, accountId, and getDeviceToken are required');
    }
    const base = storeOrigin.replace(/\/+$/, '');
    const SESSION_REFRESH_SKEW_MS = 60000;
    let writerMode = 'unopened'; // 'unopened' | 'writer' | 'handover_required' | 'read_only'
    let sessionToken = null;
    let sessionExpiresMs = 0;
    let sessionOpeningPromise = null;
    let lastCommittedSignature = null;
    let pendingEntries = null;
    let debounceTimer = null;
    let pollTimer = null;
    let handoverDetail = null;
    let syncProviderKeys = Boolean(providerKeySyncEnabled);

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
      const entries = filterSyncableEntries(pendingEntries || []);
      pendingEntries = null;
      const prepared = [];
      for (const entry of entries) {
        const bytes = entry.bytes instanceof Uint8Array
          ? entry.bytes
          : encoder.encode(String(entry.bytes ?? ''));
        const chunkId = await sha256Hex(bytes);
        prepared.push({ ...entry, bytes, chunkId });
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
          body: item.bytes,
        });
        if (!putRes.ok) {
          throw new Error(`Chunk upload failed (${putRes.status})`);
        }
      }

      const manifestBytes = encoder.encode(JSON.stringify({
        format: 'papyrus-web-working-manifest-v1',
        entries: prepared.map((item) => ({
          path: item.path,
          chunk_id: item.chunkId,
          size: item.bytes.byteLength,
          read_only_shield: Boolean(item.readOnlyOnWeb),
        })),
      }));
      const generationId = randomId16();
      const commitRes = await storeFetch(`/v1/vaults/${accountId}/generations`, {
        method: 'POST',
        useSessionToken: true,
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          generation_id: generationId,
          chunk_ids: chunkIds,
          manifest: toBase64Url(manifestBytes),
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

    async function encodePayload(recordKey, rawPayload) {
      const plainBytes = rawPayload instanceof Uint8Array
        ? rawPayload
        : encoder.encode(typeof rawPayload === 'string' ? rawPayload : JSON.stringify(rawPayload));
      if (!masterKeyBytes) return plainBytes;
      return sealSyncRecord(masterKeyBytes, accountId, recordKey, plainBytes);
    }

    async function decodePayload(recordKey, storedBytes) {
      const bytes = storedBytes instanceof Uint8Array ? storedBytes : new Uint8Array(storedBytes);
      if (!masterKeyBytes) return bytes;
      return openSyncRecord(masterKeyBytes, accountId, recordKey, bytes);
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

    async function hydrateRecord(recordKey, { asJson = false } = {}) {
      const res = await storeSessionFetch(`/v1/vaults/${accountId}/records/${recordKey}`, {
        method: 'GET',
      });
      if (res.status === 404) return null;
      if (!res.ok) {
        const problem = await res.json().catch(() => ({}));
        throw new Error(problem.message || problem.error || `Record hydrate failed (${res.status})`);
      }
      const raw = new Uint8Array(await res.arrayBuffer());
      const plain = await decodePayload(recordKey, raw);
      const etag = res.headers.get('etag');
      const updatedMs = Number(res.headers.get('x-papyrus-record-updated-ms') || 0);
      return {
        key: recordKey,
        revision: etag ? etag.replace(/^"|"$/g, '') : null,
        updatedMs,
        bytes: plain,
        data: asJson ? JSON.parse(decoder.decode(plain)) : null,
      };
    }

    async function pushRecord(recordKey, payload, { expectedRevision = null } = {}) {
      if (recordKey === 'provider-keys' && !syncProviderKeys) {
        return { ok: true, skipped: 'provider_key_sync_disabled' };
      }
      const bodyBytes = await encodePayload(recordKey, payload);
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
      return { ok: true, conflict: false, ...data };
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

    async function pushDerivedSearchRecord(searchKey, docId, title, bodyHtml, expectedRevision = null) {
      const payload = buildDocSearchRecord(docId, title, bodyHtml);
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
    }) {
      const { metaKey, bodyKey, searchKey } = await docRecordKeys(docId);
      const { body_html: _omitBodyHtml, ...metaWithoutBody } = (meta && typeof meta === 'object') ? meta : {};
      const metaPayload = { ...metaWithoutBody, id: docId };
      const metaRes = await pushRecord(metaKey, metaPayload, { expectedRevision: expectedMetaRevision });
      if (!metaRes.conflict) {
        const bodyRes = await pushRecord(bodyKey, bodyHtml, { expectedRevision: expectedBodyRevision });
        if (!bodyRes.conflict) {
          const searchRevision = await pushDerivedSearchRecord(
            searchKey,
            docId,
            metaPayload.title || '',
            bodyHtml,
            expectedSearchRevision,
          );
          return {
            ok: true,
            conflictCopy: null,
            metaKey,
            bodyKey,
            searchKey,
            metaRevision: metaRes.revision,
            bodyRevision: bodyRes.revision,
            searchRevision,
          };
        }
      }

      // Collision (412): keep remote at original docId, save local work cleanly as sibling conflict copy.
      const remoteMeta = await hydrateRecord(metaKey, { asJson: true });
      const remoteBody = await hydrateRecord(bodyKey);
      const spec = buildConflictCopySpec(docId, meta?.title || remoteMeta?.data?.title, deviceLabel);
      const conflictKeys = await docRecordKeys(spec.docId);
      const copyMeta = {
        ...metaPayload,
        id: spec.docId,
        title: spec.title,
        conflict_of: docId,
      };
      const copyMetaRes = await pushRecord(conflictKeys.metaKey, copyMeta);
      const copyBodyRes = await pushRecord(conflictKeys.bodyKey, bodyHtml);
      const copySearchRevision = await pushDerivedSearchRecord(
        conflictKeys.searchKey,
        spec.docId,
        copyMeta.title,
        bodyHtml,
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

    async function signOutAndWipe({ custody = null, clearOpfs = null, dbName = 'papyrus-web-custody' } = {}) {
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
      pushRecord,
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
    normalizedSettingSubpath,
    isVaultExcludedPath,
    isDesktopShieldMetadataPath,
    filterSyncableEntries,
    isIndexHydrationRecord,
    planIndexHydration,
    buildConflictCopySpec,
    extractSearchableText,
    buildDocSearchRecord,
    opaqueDocRecordSlot,
    sealSyncRecord,
    openSyncRecord,
    parseShortCodeOrUri,
    parseRecoveryCode,
    deriveRecoveryKeys,
    unwrapVaultKey,
    unlockWithRecoveryCode,
    startPairing,
    approvePairing,
    pollAndClaimPairing,
    claimHandoff,
    listDevices,
    revokeDevice,
    create,
  };
});
