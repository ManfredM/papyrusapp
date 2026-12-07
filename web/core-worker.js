// Papyrus Web Dedicated OPFS Core Worker (REQ-PAP-444, DET-PAP-463, DET-PAP-464).
// Owns OPFS FileSystemSyncAccessHandle I/O, detects WebKit Private Browsing
// OPFS unavailability cleanly, runs papyrus_web_wasm.wasm with zero wasm-bindgen,
// and computes exact quoted SHA-256 content_version ETags.
'use strict';

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// Pure synchronous SHA-256 matching papyrus_core::blob_store::content_version ("\"<64-hex>\"").
const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr(x, n) {
  return (x >>> n) | (x << (32 - n));
}

function sha256QuotedVersion(bytes) {
  const l = bytes.length;
  const withOne = l + 1;
  const padLen = (64 - ((withOne + 8) % 64)) % 64;
  const total = withOne + padLen + 8;
  const buf = new Uint8Array(total);
  buf.set(bytes, 0);
  buf[l] = 0x80;
  const bitLenHi = Math.floor((l * 8) / 0x100000000);
  const bitLenLo = (l * 8) >>> 0;
  const view = new DataView(buf.buffer);
  view.setUint32(total - 8, bitLenHi, false);
  view.setUint32(total - 4, bitLenLo, false);

  let h0 = 0x6a09e667;
  let h1 = 0xbb67ae85;
  let h2 = 0x3c6ef372;
  let h3 = 0xa54ff53a;
  let h4 = 0x510e527f;
  let h5 = 0x9b05688c;
  let h6 = 0x1f83d9ab;
  let h7 = 0x5be0cd19;
  const w = new Uint32Array(64);

  for (let off = 0; off < total; off += 64) {
    for (let i = 0; i < 16; i += 1) w[i] = view.getUint32(off + i * 4, false);
    for (let i = 16; i < 64; i += 1) {
      const s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >>> 3);
      const s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;
    for (let i = 0; i < 64; i += 1) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ (~e & g);
      const temp1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) >>> 0;
      h = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }
    h0 = (h0 + a) >>> 0;
    h1 = (h1 + b) >>> 0;
    h2 = (h2 + c) >>> 0;
    h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0;
    h5 = (h5 + f) >>> 0;
    h6 = (h6 + g) >>> 0;
    h7 = (h7 + h) >>> 0;
  }

  const digest = [h0, h1, h2, h3, h4, h5, h6, h7]
    .map((v) => v.toString(16).padStart(8, '0'))
    .join('');
  return `"${digest}"`;
}

function bytesToBase64(bytes) {
  let bin = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function base64ToBytes(b64) {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
  return out;
}

class MemoryBlobStoreBridge {
  constructor() {
    this.cache = new Map();
  }

  handleRpcSync(req) {
    return handleCacheRpcSync(this.cache, null, req);
  }

  async flushMutations() {}
}

function handleCacheRpcSync(cache, pendingMutations, req) {
  switch (req.op) {
    case 'get': {
      const hit = cache.get(req.key);
      if (!hit) return { status: 404 };
      return {
        status: 200,
        version: hit.version,
        data_b64: bytesToBase64(hit.bytes),
      };
    }
    case 'put_if_match': {
      const current = cache.get(req.key)?.version ?? null;
      const expected = req.expected_version ?? null;
      if (expected !== current) {
        return { status: 412, version: current };
      }
      const bytes = base64ToBytes(req.data_b64);
      const version = sha256QuotedVersion(bytes);
      cache.set(req.key, { bytes, version });
      if (pendingMutations) pendingMutations.push({ op: 'put', key: req.key, bytes });
      return { status: 200, version };
    }
    case 'put_immutable': {
      const bytes = base64ToBytes(req.data_b64);
      const version = sha256QuotedVersion(bytes);
      const existing = cache.get(req.key);
      if (existing) {
        if (existing.version === version) return { status: 200, version };
        return { status: 412, version: existing.version };
      }
      cache.set(req.key, { bytes, version });
      if (pendingMutations) pendingMutations.push({ op: 'put', key: req.key, bytes });
      return { status: 200, version };
    }
    case 'delete_if_match': {
      const existing = cache.get(req.key);
      if (!existing) return { status: 404 };
      if (existing.version !== req.expected_version) {
        return { status: 412, version: existing.version };
      }
      cache.delete(req.key);
      if (pendingMutations) pendingMutations.push({ op: 'delete', key: req.key });
      return { status: 204 };
    }
    case 'list_prefix': {
      const keys = [];
      for (const key of cache.keys()) {
        if (key.startsWith(req.prefix)) keys.push(key);
      }
      keys.sort();
      return { status: 200, keys };
    }
    default:
      return { status: 400, error: `Unknown blob op: ${req.op}` };
  }
}

class OpfsBlobStoreBridge {
  constructor(rootDir) {
    this.rootDir = rootDir;
    this.cache = new Map();
    this.pendingMutations = [];
    this.flushQueue = Promise.resolve();
  }

  async loadExisting() {
    const walk = async (dir, base) => {
      for await (const [name, handle] of dir.entries()) {
        const rel = base ? `${base}/${name}` : name;
        if (handle.kind === 'directory') {
          await walk(handle, rel);
        } else if (handle.kind === 'file') {
          const access = await handle.createSyncAccessHandle();
          try {
            const size = access.getSize();
            const buf = new Uint8Array(size);
            if (size > 0) access.read(buf, { at: 0 });
            this.cache.set(rel, { bytes: buf, version: sha256QuotedVersion(buf) });
          } finally {
            access.close();
          }
        }
      }
    };
    await walk(this.rootDir, '');
  }

  handleRpcSync(req) {
    return handleCacheRpcSync(this.cache, this.pendingMutations, req);
  }

  flushMutations() {
    const run = this.flushQueue.then(async () => {
      while (this.pendingMutations.length > 0) {
        const batch = this.pendingMutations.splice(0, this.pendingMutations.length);
        for (const mut of batch) {
          const parts = mut.key.split('/').filter(Boolean);
          const leaf = parts[parts.length - 1];
          let dir = this.rootDir;
          if (mut.op === 'put') {
            for (let i = 0; i < parts.length - 1; i += 1) {
              dir = await dir.getDirectoryHandle(parts[i], { create: true });
            }
            const fileHandle = await dir.getFileHandle(leaf, { create: true });
            const access = await fileHandle.createSyncAccessHandle();
            try {
              access.truncate(0);
              access.write(mut.bytes, { at: 0 });
              access.flush();
            } finally {
              access.close();
            }
          } else if (mut.op === 'delete') {
            try {
              for (let i = 0; i < parts.length - 1; i += 1) {
                dir = await dir.getDirectoryHandle(parts[i], { create: false });
              }
              await dir.removeEntry(leaf);
            } catch (_) {
              // Ignore missing paths during idempotent cleanup.
            }
          }
        }
      }
    });
    this.flushQueue = run.catch(() => {});
    return run;
  }
}

let bridge = null;
let wasmExports = null;
let opfsInitError = null;
let initPromise = null;

function writeBytesToWasm(bytes) {
  const ptr = wasmExports.alloc(bytes.length);
  new Uint8Array(wasmExports.memory.buffer, ptr, bytes.length).set(bytes);
  return { ptr, len: bytes.length };
}

function readLengthPrefixedOutput(outPtr) {
  const header = new DataView(wasmExports.memory.buffer, outPtr, 4);
  const len = header.getUint32(0, true);
  const slice = new Uint8Array(wasmExports.memory.buffer, outPtr + 4, len).slice();
  wasmExports.dealloc(outPtr, 4 + len);
  return slice;
}

function returnBytesToWasm(bytes) {
  const ptr = wasmExports.alloc(4 + bytes.length);
  const view = new DataView(wasmExports.memory.buffer);
  view.setUint32(ptr, bytes.length, true);
  new Uint8Array(wasmExports.memory.buffer, ptr + 4, bytes.length).set(bytes);
  return ptr;
}

async function sha384Integrity(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-384', bytes));
  let bin = '';
  for (let i = 0; i < digest.length; i += 1) bin += String.fromCharCode(digest[i]);
  return `sha384-${btoa(bin)}`;
}

async function ensureReady(wasmUrl, mode = 'persistent', wasmIntegrity = '') {
  if (wasmExports && bridge) return { ok: true };
  if (opfsInitError) return { ok: false, error: opfsInitError };
  if (!initPromise) {
    initPromise = (async () => {
      if (mode === 'temporary') {
        bridge = new MemoryBlobStoreBridge();
      } else {
        let rootDir;
        try {
          if (!self.navigator?.storage?.getDirectory) {
            throw new Error('OPFS storage.getDirectory is unavailable');
          }
          rootDir = await self.navigator.storage.getDirectory();
          // Verify synchronous access handle availability inside Worker before proceeding.
          const probeDir = await rootDir.getDirectoryHandle('.papyrus-probe', { create: true });
          const probeFile = await probeDir.getFileHandle('.probe', { create: true });
          if (typeof probeFile.createSyncAccessHandle !== 'function') {
            throw new Error('FileSystemSyncAccessHandle is unavailable');
          }
          const probeAccess = await probeFile.createSyncAccessHandle();
          probeAccess.close();
          await probeDir.removeEntry('.probe').catch(() => {});
        } catch (err) {
          opfsInitError = {
            code: 'opfs_unavailable',
            message:
              'Browser private/persistent file storage (OPFS) is unavailable in this browsing mode.',
            detail: String(err?.message || err),
          };
          return { ok: false, error: opfsInitError };
        }

        bridge = new OpfsBlobStoreBridge(rootDir);
        await bridge.loadExisting();
      }

function getWorkerLocation() {
  if (typeof self !== 'undefined' && self?.location) return self.location;
  if (typeof location !== 'undefined' && location) return location;
  return null;
}

function validateSameOriginWasmUrl(rawUrl) {
  const target = typeof rawUrl === 'string' && rawUrl.trim() ? rawUrl.trim() : './dist/papyrus_web_wasm.wasm';
  const loc = getWorkerLocation();
  const baseHref = loc?.href;
  if (typeof baseHref === 'string' && baseHref && typeof URL === 'function') {
    let resolved;
    try {
      resolved = new URL(target, baseHref);
    } catch (_) {
      throw Object.assign(new Error('Invalid WASM URL'), { code: 'wasm_origin_forbidden' });
    }
    const expectedOrigin = loc.origin || new URL(baseHref).origin;
    if (
      (resolved.protocol !== 'https:' && resolved.protocol !== 'http:')
      || resolved.origin !== expectedOrigin
    ) {
      throw Object.assign(new Error('Cross-origin WASM URLs are forbidden'), { code: 'wasm_origin_forbidden' });
    }
    return resolved.href;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(target) || target.startsWith('//')) {
    throw Object.assign(new Error('Cross-origin or scheme-prefixed WASM URLs are forbidden'), { code: 'wasm_origin_forbidden' });
  }
  return target;
}

      let safeWasmUrl;
      try {
        safeWasmUrl = validateSameOriginWasmUrl(wasmUrl);
      } catch (err) {
        opfsInitError = {
          code: err?.code || 'wasm_origin_forbidden',
          message: String(err?.message || 'Cross-origin WASM URLs are forbidden'),
        };
        initPromise = null;
        return { ok: false, error: opfsInitError };
      }

      const resp = await fetch(safeWasmUrl, { redirect: 'error' }).catch((err) => ({ ok: false, status: 0, error: err }));
      if (!resp.ok) {
        const isRedirectErr = resp.error && resp.status === 0;
        opfsInitError = {
          code: isRedirectErr ? 'wasm_origin_forbidden' : 'wasm_load_failed',
          message: isRedirectErr ? 'WASM fetch redirect or origin policy violation.' : `Failed to fetch WASM core (${resp.status})`,
        };
        initPromise = null;
        return { ok: false, error: opfsInitError };
      }
      const respLoc = getWorkerLocation();
      if (resp.url && typeof respLoc?.href === 'string' && typeof URL === 'function') {
        const respUrl = new URL(resp.url, respLoc.href);
        const expectedOrigin = respLoc.origin || new URL(respLoc.href).origin;
        if (respUrl.origin !== expectedOrigin) {
          opfsInitError = {
            code: 'wasm_origin_forbidden',
            message: 'WASM response resolved to a non-matching origin.',
          };
          initPromise = null;
          return { ok: false, error: opfsInitError };
        }
      }
      const bytes = await resp.arrayBuffer();
      const expected = typeof wasmIntegrity === 'string' ? wasmIntegrity.trim() : '';
      if (expected) {
        if (!/^sha384-[A-Za-z0-9+/=]{64}$/.test(expected) || (await sha384Integrity(bytes)) !== expected) {
          opfsInitError = {
            code: 'wasm_integrity_mismatch',
            message: 'WASM core SHA-384 integrity verification failed.',
          };
          initPromise = null;
          return { ok: false, error: opfsInitError };
        }
      }
      const { instance } = await WebAssembly.instantiate(bytes, {
        env: {
          host_random_fill(destPtr, len) {
            try {
              const start = destPtr >>> 0;
              const total = len >>> 0;
              if (total === 0) return 0;
              const buf = wasmExports.memory.buffer;
              if (start > buf.byteLength || total > buf.byteLength - start) {
                return -1;
              }
              for (let offset = 0; offset < total; offset += 65536) {
                const slice = new Uint8Array(buf, start + offset, Math.min(65536, total - offset));
                crypto.getRandomValues(slice);
              }
              return 0;
            } catch (_) {
              return -1;
            }
          },
          host_blob_rpc(reqPtr, reqLen) {
            const raw = new Uint8Array(wasmExports.memory.buffer, reqPtr, reqLen);
            const req = JSON.parse(decoder.decode(raw));
            const reply = bridge.handleRpcSync(req);
            return returnBytesToWasm(encoder.encode(JSON.stringify(reply)));
          },
        },
      });
      wasmExports = instance.exports;
      return { ok: true };
    })();
  }
  return initPromise;
}

self.addEventListener('message', async (event) => {
  const msg = event.data || {};
  const id = msg.id;
  try {
    if (msg.op === 'init' || msg.op === 'health') {
      const ready = await ensureReady(msg.wasmUrl, msg.mode || 'persistent', msg.wasmIntegrity || '');
      if (!ready.ok) {
        self.postMessage({ id, ok: false, error: ready.error });
        return;
      }
      self.postMessage({
        id,
        ok: true,
        result: { ready: true, mode: msg.mode || 'persistent', cachedKeys: bridge.cache.size },
      });
      return;
    }

    if (msg.op === 'http') {
      const ready = await ensureReady(msg.wasmUrl, msg.mode || 'persistent', msg.wasmIntegrity || '');
      if (!ready.ok) {
        self.postMessage({ id, ok: false, error: ready.error });
        return;
      }
      const reqJson = encoder.encode(JSON.stringify(msg.request));
      const { ptr, len } = writeBytesToWasm(reqJson);
      const outPtr = wasmExports.handle_http(ptr, len);
      wasmExports.dealloc(ptr, len);
      const outBytes = readLengthPrefixedOutput(outPtr);
      await bridge.flushMutations();
      const response = JSON.parse(decoder.decode(outBytes));
      self.postMessage({ id, ok: true, response });
      return;
    }

    if (msg.op === 'close') {
      if (bridge) await bridge.flushMutations();
      self.postMessage({ id, ok: true });
      self.close();
    }
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      error: { code: 'worker_error', message: String(err?.message || err) },
    });
  }
});
