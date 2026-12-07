// Papyrus Web single-owner OPFS tab coordination via Web Locks + BroadcastChannel
// (REQ-PAP-444, DET-PAP-464, issue #1939).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebCoordinator = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const LOCK_NAME = 'papyrus-web-core-owner';
  const CHANNEL_NAME = 'papyrus-web-core-rpc';
  const ALLOWED_REMOTE_OPS = new Set(['http', 'health']);

  function create({
    workerUrl = './core-worker.js',
    wasmUrl = './dist/papyrus_web_wasm.wasm',
    wasmIntegrity = '',
    lockName = LOCK_NAME,
    channelName = CHANNEL_NAME,
    mode = 'persistent',
    onRoleChange = () => {},
  } = {}) {
    const tabId = crypto.randomUUID ? crypto.randomUUID() : String(Math.random()).slice(2);
    const channel = mode === 'temporary' ? null : new BroadcastChannel(channelName);
    const pendingRemote = new Map();
    let role = 'initializing'; // 'leader' | 'follower' | 'closed'
    let leaderWorker = null;
    let releaseLock = null;
    let nextReqId = 1;
    let closed = false;
    let readyResolve;
    const readyPromise = new Promise((r) => {
      readyResolve = r;
    });

    function setRole(next) {
      if (role === next) return;
      role = next;
      try {
        onRoleChange(role);
      } catch (_) {}
    }

    function sendWorkerRpc(op, extra = {}) {
      return new Promise((resolve, reject) => {
        if (!leaderWorker) {
          reject(new Error('Leader worker not active'));
          return;
        }
        const id = `w-${tabId}-${nextReqId++}`;
        const onMessage = (ev) => {
          if (ev.data?.id !== id) return;
          leaderWorker?.removeEventListener('message', onMessage);
          if (ev.data.ok) resolve(ev.data);
          else reject(Object.assign(new Error(ev.data.error?.message || 'Worker error'), ev.data.error));
        };
        leaderWorker.addEventListener('message', onMessage);
        leaderWorker.postMessage({ id, op, wasmUrl, wasmIntegrity, mode, ...extra });
      });
    }

    channel?.addEventListener('message', async (event) => {
      const msg = event.data || {};
      if (msg.type === 'rpc_request' && role === 'leader' && !closed) {
        if (typeof msg.rpcId !== 'string' || !msg.rpcId) return;
        if (typeof msg.op !== 'string' || !ALLOWED_REMOTE_OPS.has(msg.op)) {
          channel.postMessage({
            type: 'rpc_reply',
            rpcId: msg.rpcId,
            from: tabId,
            ok: false,
            error: {
              code: 'forbidden_rpc_op',
              message: `Remote RPC op '${String(msg.op)}' is not permitted.`,
            },
          });
          return;
        }
        try {
          const data = await sendWorkerRpc(msg.op, { request: msg.request });
          channel.postMessage({
            type: 'rpc_reply',
            rpcId: msg.rpcId,
            from: tabId,
            ok: true,
            response: data.response,
            result: data.result,
          });
        } catch (err) {
          channel.postMessage({
            type: 'rpc_reply',
            rpcId: msg.rpcId,
            from: tabId,
            ok: false,
            error: { code: err.code || 'worker_error', message: err.message },
          });
        }
      } else if (msg.type === 'rpc_reply') {
        const entry = pendingRemote.get(msg.rpcId);
        if (!entry) return;
        pendingRemote.delete(msg.rpcId);
        clearTimeout(entry.timer);
        if (msg.ok) entry.resolve(msg);
        else entry.reject(Object.assign(new Error(msg.error?.message || 'Remote worker error'), msg.error));
      } else if (msg.type === 'leader_ready' && role === 'initializing') {
        setRole('follower');
        readyResolve('follower');
      }
    });

    // Temporary shared-computer sessions isolate volatile memory per tab without Web Locks or OPFS.
    if (mode !== 'temporary' && typeof navigator !== 'undefined' && navigator.locks?.request) {
      // Check immediately if a leader already holds the lock so follower doesn't hang waiting.
      navigator.locks.query().then((state) => {
        const held = (state.held || []).some((l) => l.name === lockName);
        if (held && role === 'initializing') {
          setRole('follower');
          readyResolve('follower');
        }
      }).catch(() => {});

      navigator.locks.request(lockName, async () => {
        if (closed) return;
        leaderWorker = new Worker(workerUrl);
        await sendWorkerRpc('init');
        setRole('leader');
        readyResolve('leader');
        channel?.postMessage({ type: 'leader_ready', tabId });
        await new Promise((resolve) => {
          releaseLock = resolve;
        });
      }).catch((err) => {
        setRole('unavailable');
        if (leaderWorker) {
          leaderWorker.terminate();
          leaderWorker = null;
        }
        readyResolve({ error: err });
      });
    } else {
      // Temporary RAM mode or fallback when Web Locks API is absent.
      leaderWorker = new Worker(workerUrl);
      sendWorkerRpc('init').then(() => {
        setRole('leader');
        readyResolve('leader');
      }).catch((err) => {
        setRole('unavailable');
        leaderWorker.terminate();
        leaderWorker = null;
        readyResolve({ error: err });
      });
    }

    async function callHttp(request) {
      const ready = await readyPromise;
      if (ready && ready.error) throw ready.error;
      if (closed) throw new Error('Coordinator closed');
      if (role === 'leader') {
        const res = await sendWorkerRpc('http', { request });
        return res.response;
      }
      // Forward via BroadcastChannel to active leader tab; retry briefly if failover occurs mid-flight.
      for (let attempt = 0; attempt < 3; attempt += 1) {
        if (role === 'leader') {
          const res = await sendWorkerRpc('http', { request });
          return res.response;
        }
        try {
          const rpcId = `bc-${tabId}-${nextReqId++}`;
          const reply = await new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
              pendingRemote.delete(rpcId);
              reject(new Error('leader_timeout'));
            }, 3000);
            pendingRemote.set(rpcId, { resolve, reject, timer });
            channel.postMessage({ type: 'rpc_request', rpcId, op: 'http', request });
          });
          return reply.response;
        } catch (err) {
          if (attempt === 2 || err.message !== 'leader_timeout') throw err;
          await new Promise((r) => setTimeout(r, 100));
        }
      }
      throw new Error('No leader available');
    }

    async function health() {
      const ready = await readyPromise;
      if (ready && ready.error) throw ready.error;
      if (role === 'leader') {
        const res = await sendWorkerRpc('health');
        return { role, ...(res.result || {}) };
      }
      const rpcId = `bc-${tabId}-${nextReqId++}`;
      const reply = await new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          pendingRemote.delete(rpcId);
          reject(new Error('leader_timeout'));
        }, 3000);
        pendingRemote.set(rpcId, { resolve, reject, timer });
        channel.postMessage({ type: 'rpc_request', rpcId, op: 'health' });
      });
      return { role, ...(reply.result || {}) };
    }

    async function close() {
      if (closed) return;
      closed = true;
      setRole('closed');
      if (leaderWorker) {
        try {
          await sendWorkerRpc('close');
        } catch (_) {}
        leaderWorker.terminate();
        leaderWorker = null;
      }
      if (releaseLock) {
        releaseLock();
        releaseLock = null;
      }
      channel?.close();
    }

    return {
      tabId,
      mode,
      get role() {
        return role;
      },
      waitReady: () => readyPromise,
      callHttp,
      health,
      close,
    };
  }

  return { create, LOCK_NAME, CHANNEL_NAME };
});
