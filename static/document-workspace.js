(function (root) {
  "use strict";
  const VERSION = 1;
  const ACTIVITY = new Set(["idle", "busy", "completed", "attention"]);
  function cleanId(value) { return typeof value === "string" && value.trim() ? value.trim() : null; }
  function choiceModule() {
    if (root.PapyrusModelChoice) return root.PapyrusModelChoice;
    if (typeof require === "function") {
      try { return require("./model-choice.js"); } catch (_) {}
    }
    return null;
  }
  function fallbackNormalizeChoice(value) {
    if (value == null) return null;
    if (typeof value === "string") {
      const ref = cleanId(value);
      return ref && /^[a-z0-9-]+\/.+$/.test(ref) ? { model: ref } : null;
    }
    if (typeof value !== "object" || Array.isArray(value)) return null;
    let model = cleanId(value.model) || cleanId(value.modelId) || cleanId(value.model_id);
    let route = cleanId(value.route) || cleanId(value.routeMode) || cleanId(value.route_mode);
    let thinking = cleanId(value.thinking) || cleanId(value.thinkingEffort) || cleanId(value.thinking_effort);
    if (!model && value.id) {
      const id = cleanId(value.id);
      const provider = cleanId(value.provider);
      model = id && id.includes("/") ? id : (id && provider ? `${provider}/${id}` : null);
    } else if (!model && value.model && typeof value.model === "object") {
      const id = cleanId(value.model.id);
      const provider = cleanId(value.model.provider);
      model = id && id.includes("/") ? id : (id && provider ? `${provider}/${id}` : null);
    }
    if (!model || !/^[a-z0-9-]+\/.+$/.test(model)) return null;
    const isAuto = model.endsWith("/auto");
    const effectiveRoute = isAuto && route && route !== "automatic" ? route : undefined;
    const out = { model };
    if (effectiveRoute) out.route = effectiveRoute;
    if (thinking) out.thinking = thinking;
    return out;
  }
  function normalizeChoice(value) {
    const mod = choiceModule();
    if (mod && typeof mod.normalize === "function") return mod.normalize(value);
    return fallbackNormalizeChoice(value);
  }
  // DET-PAP-434: canonical `{ model, route?, thinking? }` (or `null` when unset).
  // Converts legacy saved shapes on read without rewriting concrete refs to `*/auto`.
  function cleanChoice(value, fallback) {
    const primary = normalizeChoice(value);
    if (primary) return primary;
    return normalizeChoice(fallback);
  }
  // REQ-PAP-353 / DET-PAP-346: application-wide visibility, independent of choices and keys.
  function hiddenProviders(text) {
    try { const value = JSON.parse(text || '[]'); return Array.isArray(value) ? [...new Set(value.filter(id => typeof id === 'string' && id.length))] : []; }
    catch (_) { return []; }
  }
  function modelProvider(provider) { return ["mistralrs", "prism"].includes(provider) ? "local" : provider; }
  function providerExclusions(hidden) { return [...new Set(hidden.map(modelProvider))]; }
  function cloudModelSelection(text) {
    if (text == null) return null;
    try { const value = JSON.parse(text); return Array.isArray(value) ? [...new Set(value.filter(id => typeof id === 'string' && id.length))] : null; }
    catch (_) { return null; }
  }
  function cloudModelIncluded(model, selection) {
    // REQ-PAP-354: one provider control includes all its current hosted models.
    if (model.provider !== 'ollama-cloud') return true;
    const discovered = typeof model.discovered === 'boolean' ? model.discovered : model.id.startsWith('ollama-cloud/');
    if (selection === null) return !discovered;
    return selection.includes(model.id);
  }
  function visibleModels(models, hidden, cloudSelection = null) {
    const excluded = new Set(providerExclusions(hidden));
    return models.filter(model => model.offered !== false && model.local_enabled !== false && !excluded.has(modelProvider(model.provider)) && (model.provider !== 'ollama-cloud' || cloudModelIncluded(model, cloudSelection)));
  }
  function empty() { return { entries: [], activeDocumentId: null, revision: 0 }; }
  function seedInitialChoices(documentIds, choices, defaultChoice, shippedChoice) {
    const source = choices && typeof choices === "object" ? choices : {};
    const savedDefault = cleanChoice(defaultChoice);
    const standard = savedDefault || cleanChoice(shippedChoice);
    const seeded = {};
    const seen = new Set();
    for (const rawId of Array.isArray(documentIds) ? documentIds : []) {
      const id = cleanId(rawId);
      if (!id || seen.has(id)) continue;
      seen.add(id);
      const saved = cleanChoice(source[id]);
      seeded[id] = saved || standard;
    }
    return { profiles: seeded, newDocumentDefault: standard };
  }
  function normalizeEntry(value) {
    const documentId = cleanId(value && (value.documentId || value.document_id || value.id));
    if (!documentId) return null;
    return {
      documentId,
      title: typeof value.title === "string" && value.title ? value.title : "Untitled",
      modified: Boolean(value.modified),
      activity: ACTIVITY.has(value.activity) ? value.activity : "idle",
    };
  }
  function restore(entries, activeDocumentId) {
    const seen = new Set();
    const normalized = [];
    for (const raw of Array.isArray(entries) ? entries : []) {
      const entry = normalizeEntry(raw);
      if (!entry || seen.has(entry.documentId)) continue;
      seen.add(entry.documentId); normalized.push(entry);
    }
    const active = cleanId(activeDocumentId);
    return { entries: normalized, activeDocumentId: active && seen.has(active) ? active : (normalized[0] ? normalized[0].documentId : null), revision: 0 };
  }
  function reduce(state, operation) {
    const before = state && Array.isArray(state.entries) ? state : empty();
    const op = operation || {}; const documentId = cleanId(op.documentId);
    let entries = before.entries.map(entry => ({ ...entry })); let activeDocumentId = before.activeDocumentId;
    if (op.type === "open-or-activate") {
      if (!documentId) return before;
      const index = entries.findIndex(entry => entry.documentId === documentId);
      const next = normalizeEntry({ ...(index >= 0 ? entries[index] : {}), ...(op.entry || {}), documentId });
      // Issue #1421: opening a finished or failed document is its review; the badge clears.
      if ((next.activity === "completed" || next.activity === "attention") && !(op.entry && "activity" in op.entry)) next.activity = "idle";
      if (index < 0) entries.push(next); else entries[index] = next;
      activeDocumentId = documentId;
    } else if (op.type === "ensure-background") {
      if (!documentId) return before;
      const index = entries.findIndex(entry => entry.documentId === documentId);
      const base = index >= 0 ? entries[index] : { activity: "idle" };
      const patch = op.entry || {};
      const next = normalizeEntry({
        ...base,
        ...(typeof patch.title === "string" && patch.title ? { title: patch.title } : {}),
        ...(patch.modified == null ? {} : { modified: Boolean(patch.modified) }),
        ...(ACTIVITY.has(patch.activity) ? { activity: patch.activity } : {}),
        documentId,
      });
      if (index < 0) entries.push(next); else entries[index] = next;
    } else if (op.type === "activate") {
      if (!entries.some(entry => entry.documentId === documentId)) return before;
      activeDocumentId = documentId;
    } else if (op.type === "close") {
      const index = entries.findIndex(entry => entry.documentId === documentId);
      if (index < 0) return before;
      entries.splice(index, 1);
      if (activeDocumentId === documentId) activeDocumentId = entries[index] ? entries[index].documentId : (entries[index - 1] ? entries[index - 1].documentId : null);
    } else if (op.type === "update") {
      const index = entries.findIndex(entry => entry.documentId === documentId);
      if (index < 0) return before;
      entries[index] = { ...entries[index], ...(typeof op.title === "string" && op.title ? { title: op.title } : {}), ...(op.modified == null ? {} : { modified: Boolean(op.modified) }), ...(ACTIVITY.has(op.activity) ? { activity: op.activity } : {}) };
    } else return before;
    return { entries, activeDocumentId, revision: (Number(before.revision) || 0) + 1 };
  }
  function storageKey(fingerprint) { const id = cleanId(fingerprint); return id ? "papyrus-workspace:" + id : null; }
  function navigationDecision(activeDocumentId, requestedDocumentId, speechOwnerDocumentId) {
    const active = cleanId(activeDocumentId); const requested = cleanId(requestedDocumentId); const owner = cleanId(speechOwnerDocumentId);
    const allowed = !owner || requested === owner;
    return { allowed, reason: allowed ? null : "speech", activeDocumentId: active };
  }
  function turnOwner(value) {
    const source = value || {};
    const normalized = cleanChoice(source.choice || source.profile || source.modelId);
    const choice = normalized ? Object.freeze({ ...normalized }) : null;
    return Object.freeze({ identityId: cleanId(source.identityId), documentId: cleanId(source.documentId), conversationId: cleanId(source.conversationId),
      modelId: choice ? choice.model : null, choice, generation: Number(source.generation) || 0 });
  }
  function turnKey(identityId, documentId) {
    return JSON.stringify([cleanId(identityId), cleanId(documentId)]);
  }
  // REQ-PAP-286 / DET-PAP-281: plain data survives disposal of the selected DOM.
  function conversationKey(identity, kind, id) { return JSON.stringify([identity, kind, id]); }
  function conversationState() {
    return { draft: null, follow: null, feedback: null, historyCount: 0, turn: null, retry: null, usageNotes: [], thinkingByModel: Object.create(null) };
  }
  function modelKey(model) {
    return model ? cleanId(model.ref || model.id) : null;
  }
  function directLevels(model) {
    if (!model || model.automatic === true) return [];
    const levels = model.thinking && Array.isArray(model.thinking.levels) ? model.thinking.levels : [];
    return levels.filter(level => typeof level === "string" && level.trim());
  }
  function thinkingMemory(memory) {
    const out = Object.create(null);
    if (!memory || typeof memory !== "object") return out;
    for (const [key, value] of Object.entries(memory)) {
      if (typeof value === "string" && value.trim()) out[key] = value.trim();
    }
    return out;
  }
  // CONFORMANCE: REQ-PAP-284 / UT-PAP-1120
  // Issue #1813: remember the level chosen for a directly chosen model for the session.
  function rememberThinking(memory, choice, model) {
    const next = thinkingMemory(memory), source = cleanChoice(choice), key = modelKey(model);
    if (key && source && source.model === key && !source.route && directLevels(model).includes(source.thinking)) {
      next[key] = source.thinking;
    }
    return next;
  }
  function recallThinking(memory, choice, model) {
    const source = cleanChoice(choice), key = modelKey(model);
    if (!key || (model && model.automatic === true) || (source && source.route)) return source;
    const levels = directLevels(model), known = thinkingMemory(memory);
    const remembered = Object.prototype.hasOwnProperty.call(known, key) ? known[key] : null;
    if (remembered && levels.includes(remembered)) return { model: key, thinking: remembered };
    if (source && source.thinking && levels.includes(source.thinking)) return { model: key, thinking: source.thinking };
    const fallback = model && model.thinking && typeof model.thinking.default === "string" && levels.includes(model.thinking.default)
      ? model.thinking.default : null;
    return fallback ? { model: key, thinking: fallback } : { model: key };
  }
  function turnPresentation(message, historyCount, preparing) {
    return { message, historyCount, timestamp: new Date().toISOString(), full: '', summary: '',
      answerVisible: false, steps: 0, text: preparing, records: [], terminal: null };
  }
  function reduceTurn(state, event, label) {
    if (state.terminal) return state;
    if (event.type === 'phase') {
      state.summary = ''; state.answerVisible = false; state.text = label;
    } else if (event.type === 'delta' && event.text) {
      state.summary = ''; state.answerVisible = true; state.full += event.text;
      state.text = state.full.includes('<papyrus-document>') ? label : state.full;
    } else if (event.type === 'reasoning_summary_delta' && event.text) {
      state.summary = Array.from(state.summary + event.text).slice(-4000).join('');
      if (!state.answerVisible) state.text = state.summary;
    } else if (event.type === 'tool') {
      state.steps++; state.full = ''; state.summary = ''; state.answerVisible = false; state.text = label;
    } else if (label) state.text = label;
    if (['model_route', 'source_access', 'model_file_upload', 'website_capture', 'provider_memory'].includes(event.type)) {
      // Upload status updates replace their earlier state, preserving event order.
      const index = event.type === 'model_file_upload' && event.upload?.id
        ? state.records.findIndex(row => row.type === event.type && row.upload?.id === event.upload.id) : -1;
      if (index >= 0) state.records[index] = event; else state.records.push(event);
    }
    // REQ-PAP-423 (issue #1702): the plan's latest state, re-rendered after navigation.
    if (event.type === 'plan') state.plan = event.plan;
    if (event.type === 'done' || event.type === 'error') state.terminal = event;
    return state;
  }
  function historyProjection(turns, turn) {
    // Admission persists the user before streaming; never show it twice.
    if (!turn) return { turns, overlay: null };
    if (turn.terminal && turns.length >= turn.historyCount + 2 && turns[turn.historyCount]?.role === 'user' && turns[turn.historyCount]?.text === turn.message) return { turns, overlay: null };
    return { turns: turns.slice(0, turn.historyCount), overlay: turn };
  }
  function eventProjection(owner, activeDocumentId, terminal, failed) {
    if (!owner || !owner.documentId) throw new TypeError("turn owner document is required");
    return { documentId: owner.documentId, surface: owner.documentId === cleanId(activeDocumentId) ? "active" : "tab", activity: failed ? "attention" : terminal ? "completed" : "busy" };
  }
  function cleanZooms(raw, validIds) {
    const mod = root.PapyrusDocumentZoom || (typeof require === "function" ? (() => { try { return require("./document-zoom.js"); } catch (_) { return null; } })() : null);
    if (mod && typeof mod.cleanMap === "function") return mod.cleanMap(raw, validIds);
    const out = {};
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return out;
    const hasFilter = validIds && (typeof validIds.has === "function" || Array.isArray(validIds));
    const allowed = Array.isArray(validIds) ? new Set(validIds) : validIds;
    for (const [key, value] of Object.entries(raw)) {
      const id = cleanId(key);
      if (!id || (hasFilter && !allowed.has(id))) continue;
      if (value == null || typeof value === "boolean") continue;
      const numeric = typeof value === "number" ? value : (typeof value === "string" && value.trim() ? Number(value) : NaN);
      if (!Number.isFinite(numeric) || numeric <= 0) continue;
      const clamped = Math.min(2.0, Math.max(0.5, numeric));
      const normalized = Math.round(clamped * 100) / 100;
      if (normalized !== 1) out[id] = normalized;
    }
    return out;
  }
  function serialize(state, profiles, newDocumentDefault, zoomLevels) {
    const zooms = cleanZooms(zoomLevels);
    const payload = { version: VERSION, workspace: {
      documentIds: state.entries.map(entry => entry.documentId), activeDocumentId: state.activeDocumentId,
      modified: Object.fromEntries(state.entries.filter(entry => entry.modified).map(entry => [entry.documentId, true])),
      activity: Object.fromEntries(state.entries.filter(entry => entry.activity !== "idle").map(entry => [entry.documentId, entry.activity])),
    }, profiles: Object.fromEntries(Object.entries(profiles || {}).map(([id, choice]) => [id, cleanChoice(choice)])), newDocumentDefault: cleanChoice(newDocumentDefault) };
    if (Object.keys(zooms).length > 0) payload.zooms = zooms;
    return JSON.stringify(payload);
  }
  function deserialize(text, documents, legacyChoice) {
    let parsed = null; try { parsed = JSON.parse(text || "null"); } catch (_) { parsed = null; }
    const catalogue = new Map((Array.isArray(documents) ? documents : []).filter(doc => cleanId(doc && doc.id)).map(doc => [doc.id, doc]));
    const stored = parsed && parsed.version === VERSION && parsed.workspace ? parsed : null;
    const ids = stored && Array.isArray(stored.workspace.documentIds) ? stored.workspace.documentIds : [];
    const entries = ids.filter(id => catalogue.has(id)).map(id => ({ documentId: id, title: catalogue.get(id).title, modified: stored.workspace.modified && stored.workspace.modified[id] === true, activity: ACTIVITY.has(stored.workspace.activity && stored.workspace.activity[id]) ? stored.workspace.activity[id] : "idle" }));
    const state = restore(entries, stored && stored.workspace.activeDocumentId);
    // Issue #1313 / DET-PAP-280: a stored default without a model was never set (Settings
    // cannot store one), so it is seeded on this start; the legacy last-used model never fills it.
    const storedDefault = stored ? cleanChoice(stored.newDocumentDefault) : null;
    const legacyDefault = cleanChoice(legacyChoice);
    const unseeded = Boolean(stored) && !storedDefault;
    const needsInitialSeed = stored ? unseeded : !legacyDefault;
    const newDocumentDefault = unseeded ? null : (storedDefault || legacyDefault);
    const profiles = {};
    for (const id of catalogue.keys()) { const saved = stored && stored.profiles && stored.profiles[id]; if (saved) profiles[id] = cleanChoice(saved, newDocumentDefault); }
    const zooms = cleanZooms(stored && stored.zooms, catalogue);
    // DET-PAP-277: reconciliation loss is not an explicit last-view close.
    const needsDocumentRecovery = !stored || (ids.length > 0 && entries.length === 0);
    return { state, profiles, newDocumentDefault, zooms, migrated: !stored, needsInitialSeed, needsDocumentRecovery };
  }
  // Issue #2372 / REQ-PAP-470: the starting prompt a completed document-chat
  // `create_document` turn hands to the newly opened document's chat, or null.
  function createdDocumentHandoff(destination, owns) {
    if (!owns || !destination || destination.kind !== "document") return null;
    if (!cleanId(destination.document_id) || destination.identity_ref !== owns.identity) return null;
    if (owns.current !== true) return null;
    const request = destination.handoff && typeof destination.handoff.request === "string"
      ? destination.handoff.request.trim()
      : "";
    return request || null;
  }
  // Issue #2380 / REQ-PAP-471: admission and normalized payload for a completed
  // document-chat `open_document` handoff in either `open` (foreground) or
  // `background` (delegated) mode, or null.
  function existingDocumentHandoff(destination, owns) {
    if (!owns || !destination || destination.kind !== "document") return null;
    const documentId = cleanId(destination.document_id);
    if (!documentId || destination.identity_ref !== owns.identity) return null;
    const mode = destination.mode === "background" ? "background"
      : destination.mode === "open" ? "open" : null;
    if (!mode) return null;
    if (mode === "open" && owns.current !== true) return null;
    const request = destination.handoff && typeof destination.handoff.request === "string"
      ? destination.handoff.request.trim()
      : "";
    if (mode === "background" && !request) return null;
    return {
      documentId,
      title: typeof destination.title === "string" && destination.title ? destination.title : "Untitled",
      mode,
      request: request || null,
    };
  }
  root.PapyrusDocumentWorkspace = { hiddenProviders, modelProvider, providerExclusions, cloudModelSelection, cloudModelIncluded, visibleModels, conversationKey, conversationState, rememberThinking, recallThinking, turnPresentation, reduceTurn, historyProjection, VERSION, empty, restore, reduce, storageKey, serialize, deserialize, cleanChoice, seedInitialChoices, navigationDecision, turnOwner, turnKey, eventProjection, createdDocumentHandoff, existingDocumentHandoff };
})(typeof window !== "undefined" ? window : globalThis);
