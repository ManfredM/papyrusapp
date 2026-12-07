// Papyrus Web V1 browser key custody (REQ-PAP-444, DET-PAP-464, issue #1939).
// Stores Ed25519 identity seeds and provider API keys in IndexedDB wrapped
// under a non-extractable SubtleCrypto AES-GCM-256 key, with Vault recovery-code
// bundle export/import.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebKeyCustody = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const DB_NAME = 'papyrus-web-custody';
  const DB_VERSION = 1;
  const WRAP_STORE = 'wrapping-keys';
  const SECRET_STORE = 'secrets';
  const PRIMARY_KEY_ID = 'primary-aes-gcm-v1';
  const RECOVERY_BUNDLE_SCHEMA = 2;
  const RECOVERY_PBKDF2_ITERATIONS = 600000;
  const RECOVERY_KDF_LABEL = 'PBKDF2-SHA256-600000';
  const RECOVERY_MIN_CODE_LENGTH = 12;
  const RECOVERY_SALT_BYTES = 16;
  const RECOVERY_IV_BYTES = 12;
  const wrappingKeyLocks = new Map();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  function openDb(dbName = DB_NAME) {
    return new Promise((resolve, reject) => {
      if (typeof indexedDB === 'undefined') {
        reject(new Error('IndexedDB is unavailable in this environment'));
        return;
      }
      const req = indexedDB.open(dbName, DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(WRAP_STORE)) {
          db.createObjectStore(WRAP_STORE);
        }
        if (!db.objectStoreNames.contains(SECRET_STORE)) {
          db.createObjectStore(SECRET_STORE);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error || new Error('Failed to open custody DB'));
    });
  }

  function idbGet(db, storeName, key) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeName, 'readonly');
      const req = tx.objectStore(storeName).get(key);
      req.onsuccess = () => resolve(req.result ?? null);
      req.onerror = () => reject(req.error || new Error('IDB get failed'));
    });
  }

  function idbPut(db, storeName, key, val) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeName, 'readwrite');
      tx.objectStore(storeName).put(val, key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error || new Error('IDB put failed'));
    });
  }

  function idbDelete(db, storeName, key) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeName, 'readwrite');
      tx.objectStore(storeName).delete(key);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error || new Error('IDB delete failed'));
    });
  }

  function idbListKeys(db, storeName) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeName, 'readonly');
      const req = tx.objectStore(storeName).getAllKeys();
      req.onsuccess = () => resolve(Array.isArray(req.result) ? req.result : []);
      req.onerror = () => reject(req.error || new Error('IDB getAllKeys failed'));
    });
  }

  function idbClear(db, storeName) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeName, 'readwrite');
      tx.objectStore(storeName).clear();
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error || new Error('IDB clear failed'));
    });
  }

  async function withWrappingKeyLock(dbName, fn) {
    const runWithProcessLock = async () => {
      const prev = wrappingKeyLocks.get(dbName) || Promise.resolve();
      const next = prev.then(() => fn());
      wrappingKeyLocks.set(dbName, next.catch(() => {}));
      return next;
    };
    if (typeof navigator !== 'undefined' && navigator?.locks && typeof navigator.locks.request === 'function') {
      return navigator.locks.request(`papyrus-custody-wrap-key:${dbName}`, () => runWithProcessLock());
    }
    return runWithProcessLock();
  }

  async function ensureWrappingKey(db, dbName = DB_NAME) {
    const existing = await idbGet(db, WRAP_STORE, PRIMARY_KEY_ID);
    if (existing) return existing;
    return withWrappingKeyLock(dbName, async () => {
      const again = await idbGet(db, WRAP_STORE, PRIMARY_KEY_ID);
      if (again) return again;
      const generated = await crypto.subtle.generateKey(
        { name: 'AES-GCM', length: 256 },
        false, // non-extractable: key material never leaves WebCrypto
        ['encrypt', 'decrypt'],
      );
      return new Promise((resolve, reject) => {
        const tx = db.transaction(WRAP_STORE, 'readwrite');
        const store = tx.objectStore(WRAP_STORE);
        const getReq = store.get(PRIMARY_KEY_ID);
        let chosen = generated;
        getReq.onsuccess = () => {
          if (getReq.result) {
            chosen = getReq.result;
          } else {
            store.put(generated, PRIMARY_KEY_ID);
          }
        };
        tx.oncomplete = () => resolve(chosen);
        tx.onerror = () => reject(tx.error || new Error('IDB wrap key init failed'));
      });
    });
  }

  function assertKeyPart(value, label) {
    if (typeof value !== 'string' || !value || value.includes('\0')) {
      throw new Error(`Invalid ${label}: empty or NUL byte is not allowed`);
    }
    return value;
  }

  function secretCompositeKey(service, account) {
    return `${assertKeyPart(service, 'service')}\0${assertKeyPart(account, 'account')}`;
  }

  function recoveryBundleAad(schema, kdf) {
    return encoder.encode(`papyrus-web-recovery-v${schema}:${kdf}`);
  }

  function toBase64(bytes) {
    let bin = '';
    for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
    return btoa(bin);
  }

  function fromBase64(str) {
    const bin = atob(str);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    return out;
  }

  function create({ dbName = DB_NAME } = {}) {
    async function withDb(fn) {
      const db = await openDb(dbName);
      try {
        return await fn(db);
      } finally {
        db.close();
      }
    }

    async function wrapSecret(service, account, plaintext) {
      if (!service || !account || typeof plaintext !== 'string' || !plaintext.trim()) {
        throw new Error('service, account, and non-empty secret value are required');
      }
      return withDb(async (db) => {
        const key = await ensureWrappingKey(db, dbName);
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const aad = encoder.encode(secretCompositeKey(service, account));
        const ciphertext = await crypto.subtle.encrypt(
          { name: 'AES-GCM', iv, additionalData: aad },
          key,
          encoder.encode(plaintext),
        );
        await idbPut(db, SECRET_STORE, secretCompositeKey(service, account), {
          service,
          account,
          iv: Array.from(iv),
          ciphertext: Array.from(new Uint8Array(ciphertext)),
          updatedAt: new Date().toISOString(),
        });
      });
    }

    async function unwrapSecret(service, account) {
      return withDb(async (db) => {
        const record = await idbGet(db, SECRET_STORE, secretCompositeKey(service, account));
        if (!record) return null;
        const key = await ensureWrappingKey(db, dbName);
        const iv = new Uint8Array(record.iv);
        const ct = new Uint8Array(record.ciphertext);
        const aad = encoder.encode(secretCompositeKey(service, account));
        const plaintext = await crypto.subtle.decrypt(
          { name: 'AES-GCM', iv, additionalData: aad },
          key,
          ct,
        );
        return decoder.decode(plaintext);
      });
    }

    async function deleteSecret(service, account) {
      return withDb((db) => idbDelete(db, SECRET_STORE, secretCompositeKey(service, account)));
    }

    async function listAccounts(service) {
      assertKeyPart(service, 'service');
      return withDb(async (db) => {
        const keys = await idbListKeys(db, SECRET_STORE);
        const prefix = `${service}\0`;
        return keys
          .filter((k) => typeof k === 'string' && k.startsWith(prefix))
          .map((k) => k.slice(prefix.length))
          .sort();
      });
    }

    async function ensureIdentitySeed() {
      const existing = await unwrapSecret('Papyrus Identity', 'ed25519-seed');
      if (existing) return existing;
      const seed = crypto.getRandomValues(new Uint8Array(32));
      const encoded = toBase64(seed);
      await wrapSecret('Papyrus Identity', 'ed25519-seed', encoded);
      return encoded;
    }

    async function deriveRecoveryKey(recoveryCode, salt, usages) {
      if (typeof recoveryCode !== 'string' || recoveryCode.trim().length < RECOVERY_MIN_CODE_LENGTH) {
        throw new Error(`Recovery code must be at least ${RECOVERY_MIN_CODE_LENGTH} characters`);
      }
      const baseKey = await crypto.subtle.importKey(
        'raw',
        encoder.encode(recoveryCode.trim()),
        'PBKDF2',
        false,
        ['deriveKey'],
      );
      return crypto.subtle.deriveKey(
        {
          name: 'PBKDF2',
          salt,
          iterations: RECOVERY_PBKDF2_ITERATIONS,
          hash: 'SHA-256',
        },
        baseKey,
        { name: 'AES-GCM', length: 256 },
        false,
        usages,
      );
    }

    async function exportRecoveryBundle(recoveryCode) {
      return withDb(async (db) => {
        const keys = await idbListKeys(db, SECRET_STORE);
        const entries = [];
        for (const composite of keys) {
          if (typeof composite !== 'string' || !composite.includes('\0')) continue;
          const idx = composite.indexOf('\0');
          const service = composite.slice(0, idx);
          const account = composite.slice(idx + 1);
          if (!service || !account || account.includes('\0')) continue;
          const value = await unwrapSecret(service, account);
          if (value !== null) entries.push({ service, account, value });
        }
        const salt = crypto.getRandomValues(new Uint8Array(RECOVERY_SALT_BYTES));
        const iv = crypto.getRandomValues(new Uint8Array(RECOVERY_IV_BYTES));
        const key = await deriveRecoveryKey(recoveryCode, salt, ['encrypt']);
        const aad = recoveryBundleAad(RECOVERY_BUNDLE_SCHEMA, RECOVERY_KDF_LABEL);
        const ct = await crypto.subtle.encrypt(
          { name: 'AES-GCM', iv, additionalData: aad },
          key,
          encoder.encode(JSON.stringify({ schema: RECOVERY_BUNDLE_SCHEMA, entries })),
        );
        return JSON.stringify({
          schema: RECOVERY_BUNDLE_SCHEMA,
          kdf: RECOVERY_KDF_LABEL,
          salt_b64: toBase64(salt),
          iv_b64: toBase64(iv),
          ciphertext_b64: toBase64(new Uint8Array(ct)),
        });
      });
    }

    async function importRecoveryBundle(recoveryCode, bundleJson) {
      const parsed = typeof bundleJson === 'string' ? JSON.parse(bundleJson) : bundleJson;
      if (!parsed || parsed.schema !== RECOVERY_BUNDLE_SCHEMA || parsed.kdf !== RECOVERY_KDF_LABEL) {
        throw new Error('Unsupported or legacy recovery bundle');
      }
      if (typeof parsed.salt_b64 !== 'string' || typeof parsed.iv_b64 !== 'string' || typeof parsed.ciphertext_b64 !== 'string') {
        throw new Error('Malformed recovery bundle encoding');
      }
      const salt = fromBase64(parsed.salt_b64);
      const iv = fromBase64(parsed.iv_b64);
      const ct = fromBase64(parsed.ciphertext_b64);
      if (salt.byteLength !== RECOVERY_SALT_BYTES || iv.byteLength !== RECOVERY_IV_BYTES || ct.byteLength < 16) {
        throw new Error('Invalid recovery bundle parameter lengths');
      }
      const key = await deriveRecoveryKey(recoveryCode, salt, ['decrypt']);
      const aad = recoveryBundleAad(parsed.schema, parsed.kdf);
      const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad }, key, ct);
      const payload = JSON.parse(decoder.decode(plain));
      if (!payload || payload.schema !== RECOVERY_BUNDLE_SCHEMA || !Array.isArray(payload.entries)) {
        throw new Error('Malformed recovery bundle payload');
      }
      for (const entry of payload.entries) {
        assertKeyPart(entry?.service, 'service');
        assertKeyPart(entry?.account, 'account');
        await wrapSecret(entry.service, entry.account, entry.value);
      }
      return payload.entries.length;
    }

    async function getWrappingKeyForAudit() {
      return withDb((db) => ensureWrappingKey(db, dbName));
    }

    async function deleteAll() {
      return withDb(async (db) => {
        await idbClear(db, SECRET_STORE);
        await idbClear(db, WRAP_STORE);
      });
    }

    return {
      wrapSecret,
      unwrapSecret,
      deleteSecret,
      deleteAll,
      listAccounts,
      ensureIdentitySeed,
      exportRecoveryBundle,
      importRecoveryBundle,
      getWrappingKeyForAudit,
    };
  }

  return { create, DB_NAME };
});
