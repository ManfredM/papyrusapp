// REQ-PAP-461 / DET-PAP-485 (issue #2204): per-document reflowing zoom helpers.
(function (root) {
  "use strict";
  const MIN = 0.5;
  const MAX = 2.0;
  const DEFAULT = 1.0;
  const PRESETS = Object.freeze([0.5, 0.75, 1.0, 1.25, 1.5, 2.0]);
  const STEPS = Object.freeze([0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0]);

  function normalize(value) {
    if (value == null || typeof value === "boolean") return DEFAULT;
    const numeric = typeof value === "number" ? value : (typeof value === "string" && value.trim() ? Number(value) : NaN);
    if (!Number.isFinite(numeric) || numeric <= 0) return DEFAULT;
    const clamped = Math.min(MAX, Math.max(MIN, numeric));
    return Math.round(clamped * 100) / 100;
  }

  function percent(value) {
    return Math.round(normalize(value) * 100);
  }

  function format(value) {
    return percent(value) + "%";
  }

  function stepIn(current) {
    const base = normalize(current);
    for (const stop of STEPS) {
      if (stop > base + 0.005) return stop;
    }
    return MAX;
  }

  function stepOut(current) {
    const base = normalize(current);
    for (let index = STEPS.length - 1; index >= 0; index -= 1) {
      if (STEPS[index] < base - 0.005) return STEPS[index];
    }
    return MIN;
  }

  function scaleByWheel(current, deltaY) {
    const base = normalize(current);
    if (!Number.isFinite(deltaY) || deltaY === 0) return base;
    const clampedDelta = Math.max(-240, Math.min(240, deltaY));
    let next = normalize(base * Math.exp(-clampedDelta * 0.0025));
    if (next === base) {
      next = clampedDelta < 0 ? Math.min(MAX, Math.round((base + 0.01) * 100) / 100) : Math.max(MIN, Math.round((base - 0.01) * 100) / 100);
    }
    return next;
  }

  function scaleByFactor(startZoom, factor) {
    const base = normalize(startZoom);
    if (!Number.isFinite(factor) || factor <= 0) return base;
    return normalize(base * factor);
  }

  function shortcutAction(event) {
    if (!event || event.defaultPrevented || event.altKey) return null;
    if (!(event.metaKey || event.ctrlKey)) return null;
    const key = typeof event.key === "string" ? event.key : "";
    const code = typeof event.code === "string" ? event.code : "";
    if (key === "+" || key === "=" || code === "Equal" || code === "NumpadAdd") return "in";
    if (key === "-" || key === "_" || code === "Minus" || code === "NumpadSubtract") return "out";
    if (key === "0" || code === "Digit0" || code === "Numpad0") return "reset";
    return null;
  }

  function cleanMap(raw, validIds) {
    const out = {};
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return out;
    const hasFilter = validIds && (typeof validIds.has === "function" || Array.isArray(validIds));
    const allowed = Array.isArray(validIds) ? new Set(validIds) : validIds;
    for (const [key, value] of Object.entries(raw)) {
      const id = typeof key === "string" ? key.trim() : "";
      if (!id) continue;
      if (hasFilter && !allowed.has(id)) continue;
      const zoom = normalize(value);
      if (zoom !== DEFAULT) out[id] = zoom;
    }
    return out;
  }

  root.PapyrusDocumentZoom = Object.freeze({
    MIN, MAX, DEFAULT, PRESETS, STEPS,
    normalize, percent, format, stepIn, stepOut, scaleByWheel, scaleByFactor, shortcutAction, cleanMap,
  });
})(typeof window !== "undefined" ? window : globalThis);
