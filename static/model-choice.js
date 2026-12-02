// DET-PAP-434 / UT-PAP-1095: One canonical choice record `{ model, route?, thinking? }`
// and its conversions from every legacy shape.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusModelChoice = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const ALLOWED_KEYS = new Set(['model', 'route', 'thinking']);

  function clean(value) {
    if (typeof value !== 'string') return undefined;
    const trimmed = value.trim();
    return trimmed ? trimmed : undefined;
  }

  function parseRef(value) {
    if (typeof value !== 'string') return null;
    const slash = value.indexOf('/');
    if (slash <= 0) return null;
    const provider = value.slice(0, slash);
    const target = value.slice(slash + 1);
    if (!target || !/^[a-z0-9-]+$/.test(provider)) return null;
    return {
      ref: `${provider}/${target}`,
      provider,
      target,
      isAuto: target === 'auto',
      modelName: target === 'auto' ? null : target,
    };
  }

  function parseRefOrThrow(value) {
    const parsed = parseRef(value);
    if (!parsed) throw new TypeError(`malformed model reference ${value}`);
    return parsed;
  }

  function isAuto(value) {
    return Boolean(parseRef(value)?.isAuto);
  }

  function providerOf(value) {
    return parseRef(value)?.provider || null;
  }

  function buildChoice(parsed, route, thinking) {
    const cleanRoute = clean(route);
    const cleanThinking = clean(thinking);
    if (cleanRoute && !parsed.isAuto) {
      throw new TypeError('route is only for an automatic choice');
    }
    const out = { model: parsed.ref };
    if (cleanRoute) out.route = cleanRoute;
    if (cleanThinking) out.thinking = cleanThinking;
    return out;
  }

  function validate(input) {
    if (input == null) return null;
    if (typeof input !== 'object' || Array.isArray(input)) {
      throw new TypeError('ModelChoice must be an object');
    }
    for (const key of Object.keys(input)) {
      if (!ALLOWED_KEYS.has(key)) {
        throw new TypeError(`unknown field \`${key}\``);
      }
    }
    const parsed = parseRefOrThrow(clean(input.model));
    return buildChoice(parsed, input.route, input.thinking);
  }

  function normalize(input) {
    if (input == null) return null;
    if (typeof input === 'string') {
      const parsed = parseRef(input.trim());
      return parsed ? { model: parsed.ref } : null;
    }
    if (typeof input !== 'object' || Array.isArray(input)) return null;
    if (typeof input.model === 'string') {
      try {
        return validate({
          model: input.model,
          ...(input.route !== undefined ? { route: input.route } : {}),
          ...(input.thinking !== undefined ? { thinking: input.thinking } : {}),
        });
      } catch {
        return null;
      }
    }
    if (typeof input.modelId === 'string') {
      try {
        return fromWritingProfile(input);
      } catch {
        return null;
      }
    }
    if (typeof input.model_id === 'string') {
      try {
        return fromStyleWorkspace(input);
      } catch {
        return null;
      }
    }
    if (typeof input.id === 'string' || (input.model && typeof input.model === 'object')) {
      try {
        return fromFunctionModel(input);
      } catch {
        return null;
      }
    }
    return null;
  }

  function fromWritingProfile(input) {
    if (input == null) return null;
    const id = clean(input.modelId);
    if (!id) return null;
    const parsed = parseRefOrThrow(id);
    const route = clean(input.routeMode);
    const effectiveRoute = parsed.isAuto && route && route !== 'automatic' ? route : undefined;
    return buildChoice(parsed, effectiveRoute, clean(input.thinkingEffort));
  }

  function fromFunctionModel(input) {
    if (input == null) return null;
    const inner = input.model && typeof input.model === 'object' ? input.model : input;
    const rawId = clean(inner.id);
    if (!rawId) return null;
    const provider = clean(inner.provider);
    const refText = rawId.includes('/') ? rawId : (provider ? `${provider}/${rawId}` : rawId);
    const parsed = parseRefOrThrow(refText);
    return buildChoice(parsed, undefined, clean(input.thinking));
  }

  function fromStyleWorkspace(input) {
    if (input == null) return null;
    const id = clean(input.model_id);
    if (!id) return null;
    const parsed = parseRefOrThrow(id);
    const route = clean(input.route_mode);
    const effectiveRoute = parsed.isAuto && route && route !== 'automatic' ? route : undefined;
    const thinking = clean(input.thinking_effort) || clean(input.thinking);
    return buildChoice(parsed, effectiveRoute, thinking);
  }

  function equals(a, b) {
    const left = normalize(a);
    const right = normalize(b);
    if (!left || !right) return left === right;
    return left.model === right.model
      && (left.route || null) === (right.route || null)
      && (left.thinking || null) === (right.thinking || null);
  }

  return Object.freeze({
    parseRef,
    isAuto,
    providerOf,
    validate,
    normalize,
    fromWritingProfile,
    fromFunctionModel,
    fromStyleWorkspace,
    equals,
  });
});
