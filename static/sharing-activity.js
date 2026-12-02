// DET-PAP-163 / REQ-PAP-179: identity-scoped delivery activity that survives
// the dialog which started it. This module is deliberately DOM-free so the
// state transitions and restart recovery can be verified independently.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  if (root) root.PapyrusSharingActivity = api;
})(typeof window !== 'undefined' ? window : globalThis, function () {
  'use strict';

  const SCHEMA = 1;
  const PREFIX = 'papyrus-sharing-activity-v1:';
  const LIMIT = 40;
  const STATES = new Set(['queued', 'sending', 'delivered', 'failed', 'unknown']);
  const LEGAL = {
    queued: new Set(['sending', 'failed', 'unknown']),
    sending: new Set(['delivered', 'failed', 'unknown']),
    failed: new Set(['sending']),
    unknown: new Set(['sending']),
    delivered: new Set(),
  };

  function clone(value) { return JSON.parse(JSON.stringify(value)); }
  function key(fingerprint) { return PREFIX + String(fingerprint || ''); }
  function text(value, max) {
    return typeof value === 'string' && value.length <= max ? value : null;
  }
  function validRecipient(value) {
    return value && text(value.identity, 512) && text(value.label, 512)
      && STATES.has(value.state) && (value.detail == null || text(value.detail, 2048))
      && (value.attempted_at == null || text(value.attempted_at, 64))
      && (value.completed_at == null || text(value.completed_at, 64));
  }
  function validRecord(value) {
    return value && value.schema === SCHEMA && text(value.id, 128)
      && text(value.document_id, 512) && text(value.document_title, 1024)
      && (value.version == null || Number.isInteger(value.version))
      && (value.publication_index == null
        || (Number.isInteger(value.publication_index) && value.publication_index >= 0))
      && text(value.created_at, 64) && text(value.updated_at, 64)
      && Array.isArray(value.recipients) && value.recipients.length > 0
      && value.recipients.length <= 200 && value.recipients.every(validRecipient);
  }
  function terminal(record) {
    return record.recipients.every(recipient => recipient.state === 'delivered');
  }
  function prune(records) {
    const ordered = records.slice().sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    const unsettled = ordered.filter(record => !terminal(record));
    const settled = ordered.filter(terminal);
    return unsettled.concat(settled.slice(0, Math.max(0, LIMIT - unsettled.length))).slice(0, LIMIT);
  }
  function persist(storage, fingerprint, records) {
    try {
      storage.setItem(key(fingerprint), JSON.stringify(records));
      return null;
    } catch (error) {
      return error && error.message ? error.message : 'Storage is unavailable.';
    }
  }
  function load(storage, fingerprint) {
    let parsed = [], warning = null, changed = false;
    try {
      const raw = storage.getItem(key(fingerprint));
      parsed = raw ? JSON.parse(raw) : [];
      if (!Array.isArray(parsed) || !parsed.every(validRecord)) { parsed = []; changed = true; }
    } catch (error) {
      parsed = []; changed = true;
      warning = error && error.message ? error.message : 'Stored activity could not be read.';
    }
    const records = prune(parsed.map(record => {
      const copy = clone(record);
      for (const recipient of copy.recipients) {
        if (recipient.state === 'queued' || recipient.state === 'sending') {
          recipient.state = 'unknown';
          recipient.detail = null;
          recipient.completed_at = null;
          changed = true;
        }
      }
      return copy;
    }));
    if (changed) warning = persist(storage, fingerprint, records) || warning;
    return { records, warning };
  }
  function begin(storage, fingerprint, records, input) {
    if (input.publication_index != null
        && (!Number.isInteger(input.publication_index) || input.publication_index < 0)) {
      throw new Error('Invalid sharing activity.');
    }
    const now = input.now || new Date().toISOString();
    const record = {
      schema: SCHEMA,
      id: input.id || (now + ':' + Math.random().toString(36).slice(2)),
      document_id: input.document_id,
      document_title: input.document_title,
      version: Number.isInteger(input.version) ? input.version : null,
      ...(Number.isInteger(input.publication_index) && input.publication_index >= 0
        ? { publication_index: input.publication_index } : {}),
      created_at: now,
      updated_at: now,
      recipients: input.recipients.map(recipient => ({
        identity: recipient.identity, label: recipient.label, state: 'queued',
        detail: null, attempted_at: null, completed_at: null,
      })),
    };
    if (!validRecord(record)) throw new Error('Invalid sharing activity.');
    const next = prune([record].concat(records || []));
    return { records: clone(next), record: clone(record), warning: persist(storage, fingerprint, next) };
  }
  function transition(storage, fingerprint, records, activityId, identity, state, patch) {
    if (!STATES.has(state)) throw new Error('Invalid sharing activity state.');
    const next = clone(records || []);
    const record = next.find(item => item.id === activityId);
    if (!record) throw new Error('Unknown sharing activity.');
    const recipient = record.recipients.find(item => item.identity === identity);
    if (!recipient) throw new Error('Unknown sharing recipient.');
    if (!LEGAL[recipient.state].has(state)) throw new Error('Illegal sharing activity transition.');
    const now = patch?.now || new Date().toISOString();
    recipient.state = state;
    recipient.detail = patch?.detail || null;
    if (state === 'sending') recipient.attempted_at = now;
    recipient.completed_at = state === 'delivered' || state === 'failed' ? now : null;
    if (Number.isInteger(patch?.version)) {
      if (Number.isInteger(record.publication_index)
          && Number.isInteger(record.version) && record.version !== patch.version) {
        throw new Error('Sharing activity publication cannot change.');
      }
      record.version = patch.version;
    }
    record.updated_at = now;
    const pruned = prune(next);
    return { records: clone(pruned), record: clone(record), warning: persist(storage, fingerprint, pruned) };
  }
  function retryable(record) {
    return record.recipients.filter(recipient => recipient.state === 'failed' || recipient.state === 'unknown');
  }
  function counts(records) {
    let active = 0, failed = 0;
    for (const record of records || []) {
      if (record.recipients.some(recipient => recipient.state === 'failed')) failed += 1;
      else if (record.recipients.some(recipient => recipient.state === 'queued' || recipient.state === 'sending' || recipient.state === 'unknown')) active += 1;
    }
    return { active, failed };
  }

  // DET-PAP-177 / REQ-PAP-198: one deterministic union for the version
  // confirmation. The projection accepts only durable facts and is deliberately
  // DOM-free so unavailable former recipients can never disappear because a
  // particular rendering path forgot to join the history.
  function planVersionRecipients(peers, recipients, classify) {
    const validIdentity = value => typeof value === 'string'
      && value.trim().length > 0 && value.length <= 512;
    const history = new Map();
    for (const receipt of Array.isArray(recipients) ? recipients : []) {
      if (!receipt || !validIdentity(receipt.identity)
          || !Number.isInteger(receipt.version) || receipt.version < 0) continue;
      const previous = history.get(receipt.identity);
      if (!previous || receipt.version > previous.version) history.set(receipt.identity, receipt);
    }
    const known = new Map();
    for (const peer of Array.isArray(peers) ? peers : []) {
      if (!peer || !validIdentity(peer.identity) || known.has(peer.identity)) continue;
      known.set(peer.identity, peer);
    }
    const identities = new Set([...known.keys(), ...history.keys()]);
    const planned = [];
    for (const fingerprint of identities) {
      const peer = known.get(fingerprint);
      const receipt = history.get(fingerprint);
      let eligibility = 'missing';
      if (peer) {
        const classified = typeof classify === 'function' ? classify(peer) : 'closed';
        if (classified === 'admitted' || classified === 'untested'
            || classified === 'closed' || classified === 'blocked') eligibility = classified;
        else eligibility = 'closed';
      }
      const unavailableReason = eligibility === 'admitted' || eligibility === 'untested'
        ? null : eligibility;
      const name = String(peer?.label || receipt?.label || fingerprint).trim() || fingerprint;
      planned.push({
        fingerprint,
        name,
        latest_version: receipt ? receipt.version : null,
        historical: Boolean(receipt),
        eligibility,
        unavailable_reason: unavailableReason,
        selected: Boolean(receipt) && unavailableReason == null,
      });
    }
    const sortKey = row => row.name.toLowerCase() + '\u0000' + row.fingerprint;
    planned.sort((left, right) => {
      const a = sortKey(left); const b = sortKey(right);
      return a < b ? -1 : a > b ? 1 : 0;
    });
    return planned;
  }

  function planVersionAction(recipients, selected, version) {
    const chosen = selected && typeof selected.has === 'function' ? selected : new Set();
    const count = (Array.isArray(recipients) ? recipients : []).filter(recipient =>
      recipient && recipient.unavailable_reason == null && chosen.has(recipient.fingerprint)).length;
    return { count, action: count === 0 ? 'create' : 'create_and_share', version };
  }

  return {
    SCHEMA, key, load, begin, transition, retryable, counts,
    planVersionRecipients, planVersionAction,
  };
});
