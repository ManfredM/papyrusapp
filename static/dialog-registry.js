// GENERATED from design-system/dialog-registry.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function initPapyrusSignalDialogs(root) {
  "use strict";
  const compositions = new Map();

  function register(id, render) {
    if (!id || typeof render !== "function") throw new TypeError("Dialog registration requires id and render function");
    if (compositions.has(id)) throw new TypeError(`Duplicate Dialog composition owner: ${id}`);
    compositions.set(id, render);
    return render;
  }

  function render(id, options) {
    const composition = compositions.get(id);
    if (!composition) throw new TypeError(`Missing Dialog composition owner: ${id}`);
    return composition(options || {});
  }

  function has(id) { return compositions.has(id); }
  function ids() { return Array.from(compositions.keys()).sort(); }

  root.PapyrusSignalDialogs = Object.freeze({ register, render, has, ids });
})(typeof window !== "undefined" ? window : globalThis);
