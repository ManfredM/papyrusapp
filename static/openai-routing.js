// OpenAI per-turn mode and explicit deeper-retry state (UT-PAP-223).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusOpenAiRouting = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const OPENAI_MODES = new Set(['automatic', 'luna', 'terra', 'sol', 'astra']);
  const ANTHROPIC_MODES = new Set(['automatic', 'haiku', 'sonnet', 'opus', 'fable']);
  // Issue #1509 / UT-PAP-923: Gemini families are whatever Google publishes;
  // the server's routed capabilities decide which are current.
  const GEMINI_FAMILY = /^[a-z]+(-[a-z]+)*$/;
  const EFFORTS = new Set(['none', 'low', 'medium', 'high', 'xhigh', 'max']);

  function normalizeMode(value, family) {
    if (family === 'gemini') return typeof value === 'string' && GEMINI_FAMILY.test(value) ? value : 'automatic';
    const modes = family === 'anthropic' ? ANTHROPIC_MODES : OPENAI_MODES;
    return modes.has(value) ? value : 'automatic';
  }

  function normalizeEffort(value) {
    return EFFORTS.has(value) ? value : 'medium';
  }

  function anthropicCapability(model, mode) {
    const models = model && model.routed_capabilities && model.routed_capabilities.models;
    return Array.isArray(models) ? models.find((candidate) => candidate.mode === mode) : null;
  }

  function selectionForSend(model, modeValue, effortValue, override) {
    if (!model || model.automatic !== true) return null;
    const family = ['anthropic', 'gemini'].includes(model.family) ? model.family : 'openai';
    const mode = normalizeMode(override && override.mode || modeValue, family);
    // REQ-PAP-354 / UT-PAP-944 (issue #1543): Gemini families take a thinking
    // level like Anthropic's; Automatic keeps the provider default.
    if (mode === 'automatic') return { mode, reasoningEffort: null, ...(family !== 'openai' ? { family } : {}) };
    if (family !== 'openai') {
      const capability = anthropicCapability(model, mode);
      if (capability && (!Array.isArray(capability.efforts) || capability.efforts.length === 0)) {
        return { family, mode, reasoningEffort: null };
      }
      const effort = normalizeEffort(override && override.reasoningEffort || effortValue);
      if (capability && !capability.efforts.includes(effort)) {
        return { family, mode, reasoningEffort: capability.efforts[0] || null };
      }
      return { family, mode, reasoningEffort: effort };
    }
    const capability = anthropicCapability(model, mode);
    let reasoningEffort = normalizeEffort(override && override.reasoningEffort || effortValue);
    if (capability && Array.isArray(capability.efforts) && !capability.efforts.includes(reasoningEffort)) {
      reasoningEffort = capability.efforts[0] || null;
    }
    return { mode, reasoningEffort };
  }

  function shouldPrepareInsight(model, document, mode) {
    return !!(model && (!model.family || model.family === 'openai') && model.automatic === true && model.available !== false
      && normalizeMode(mode) === 'automatic'
      && document && document.immutable !== true);
  }

  function createRetry(model, route, instruction) {
    if (!model || model.automatic !== true || !route) return null;
    const anthropic = model.family === 'anthropic';
    if (!anthropic && model.family && model.family !== 'openai') return null;
    if (!anthropic && route.selected_model === 'gpt-5.6-sol' && route.reasoning_effort === 'max') return null;
    let retryMode = 'sol';
    let retryEffort = 'max';
    if (anthropic) {
      const models = model.routed_capabilities && model.routed_capabilities.models;
      const deepest = Array.isArray(models)
        ? [...models].reverse().find((candidate) => Array.isArray(candidate.efforts) && candidate.efforts.length > 0)
        : null;
      retryMode = deepest ? deepest.mode : 'fable';
      retryEffort = deepest ? deepest.efforts[deepest.efforts.length - 1] : 'max';
      if (deepest && route.selected_model === deepest.model && route.reasoning_effort === retryEffort) return null;
      if (!deepest && route.selected_model.includes('fable') && route.reasoning_effort === 'max') return null;
    }
    let active = true;
    return {
      consume() {
        if (!active) return null;
        active = false;
        return { instruction, mode: retryMode, reasoningEffort: retryEffort };
      },
      invalidate() { active = false; },
      get active() { return active; },
    };
  }

  return { normalizeMode, normalizeEffort, selectionForSend, shouldPrepareInsight, createRetry };
});
