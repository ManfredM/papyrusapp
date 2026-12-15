// GENERATED from design-system/model-providers.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// DET-PAP-435 / REQ-PAP-429: single canonical provider display-name and
// locality table. Mirrored in `src/model_selection/providers.rs`.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusModelProviders = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const PROVIDERS = Object.freeze([
    Object.freeze({ id: 'gemini', name: 'Google Gemini', runs: 'online', routed: true }),
    Object.freeze({ id: 'openai', name: 'OpenAI', runs: 'online', routed: true }),
    Object.freeze({ id: 'anthropic', name: 'Anthropic Claude', runs: 'online', routed: true }),
    Object.freeze({ id: 'xai', name: 'xAI Grok', runs: 'online', routed: false }),
    Object.freeze({ id: 'deepseek', name: 'DeepSeek', runs: 'online', routed: false }),
    Object.freeze({ id: 'moonshot', name: 'Moonshot', runs: 'online', routed: false }),
    Object.freeze({ id: 'ollama-cloud', name: 'Ollama Cloud', runs: 'online', routed: false }),
    Object.freeze({ id: 'lent', name: 'Lent by peers', runs: 'online', routed: false }),
    Object.freeze({ id: 'papyrus', name: 'Papyrus local', runs: 'this_computer', routed: false, members: Object.freeze(['mistralrs', 'prism', 'papyrus']) }),
  ]);

  const BY_RAW_PROVIDER = new Map();
  for (const entry of PROVIDERS) {
    BY_RAW_PROVIDER.set(entry.id, entry);
    if (entry.members) {
      for (const member of entry.members) BY_RAW_PROVIDER.set(member, entry);
    }
  }

  function clean(value) {
    return typeof value === 'string' ? value.trim() : '';
  }

  function providerGroup(provider) {
    const key = clean(provider);
    if (!key) return null;
    const known = BY_RAW_PROVIDER.get(key);
    if (known) return { id: known.id, name: known.name, runs: known.runs, routed: known.routed };
    // Papyrus ships no local Ollama provider (Ollama is offered online as
    // Ollama Cloud); explicit `provider: ollama` entries stay supported only for
    // custom configurations and loopback test fixtures.
    if (key === 'ollama') return { id: 'ollama', name: 'Ollama', runs: 'this_computer', routed: false };
    const local = key === 'local' || key === 'mistralrs' || key === 'prism' || key === 'papyrus';
    return {
      id: key,
      name: key,
      runs: local ? 'this_computer' : 'online',
      routed: false,
    };
  }

  function displayName(provider) {
    const group = providerGroup(provider);
    return group ? group.name : '';
  }

  function isLocalRuns(runs) {
    return runs === 'this_computer' || runs === 'local';
  }

  function isRouted(provider) {
    const group = providerGroup(provider);
    return Boolean(group && group.routed);
  }

  function orderIndex(provider) {
    const group = providerGroup(provider);
    if (!group) return PROVIDERS.length;
    const index = PROVIDERS.findIndex((entry) => entry.id === group.id);
    return index >= 0 ? index : PROVIDERS.length;
  }

  return Object.freeze({
    PROVIDERS,
    providerGroup,
    displayName,
    isLocalRuns,
    isRouted,
    orderIndex,
  });
});
