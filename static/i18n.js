// Papyrus — interface localization runtime (issue #136, DET-PAP-073/074/075/085).
// Served at /i18n.js, embedded in the binary via include_str!, loaded before
// app.js in the editor page (ahead of locales.js which carries the catalogs).
//
// PURE + TESTABLE, in the same dependency-injection spirit as markdown.js and
// comment-scope.js. Nothing here touches the DOM, localStorage, or navigator
// directly: the browser glue in app.js injects real storage/environment, the
// unit tests inject shims. tests/i18n.test.mjs pins the behaviour
// (UT-PAP-087…090).
//
// Three responsibilities:
//   1. The single canonical registry of supported locales (DET-PAP-085) — eight
//      left-to-right locales, plus the variant-fallback policy (DET-PAP-075).
//      Right-to-left locales are deliberately absent; none is ever selectable.
//   2. A small ICU MessageFormat subset formatter (DET-PAP-073/074): named
//      interpolation `{name}`, one `{count, plural, …}` / `{sel, select, …}`
//      argument with `#`, plural categories delegated to the platform
//      Intl.PluralRules so a language with more than two categories (Russian:
//      one/few/many/other) is correct without a hand-maintained table.
//   3. The resolver + locale store: active locale = explicit stored preference
//      → environment languages narrowed to the supported set → English
//      (REQ-PAP-107), with deterministic English fallback for any missing or
//      empty key (REQ-PAP-106) — never a raw blank, never an empty control.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusI18n = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // --- 1. Canonical supported-locale registry (DET-PAP-085) -----------------
  // `tag` is the BCP-47 tag; `name` is the endonym shown in the language
  // chooser (in the language itself, so a speaker recognises it); order here is
  // the chooser's display order. `en` is the base catalog every other locale
  // falls back to. Adding a further LTR locale is: add a catalog in locales.js
  // and one entry here — no interface code changes.
  const REGISTRY = [
    { tag: 'en', name: 'English', base: true },
    { tag: 'es', name: 'Español' },
    { tag: 'fr', name: 'Français' },
    { tag: 'de', name: 'Deutsch' },
    { tag: 'pt-BR', name: 'Português (Brasil)' },
    { tag: 'ja', name: '日本語' },
    { tag: 'zh-Hans', name: '简体中文' },
    { tag: 'ko', name: '한국어' },
    { tag: 'ru', name: 'Русский' },
  ];

  const DEFAULT_LOCALE = 'en';
  const SUPPORTED = REGISTRY.map(function (r) { return r.tag; });

  // Variant-fallback policy (DET-PAP-075): an unshipped regional/script variant
  // narrows to a defined shipped locale rather than falling straight to
  // English. Keys are matched case-insensitively on the whole tag and on the
  // primary subtag. Only entries that would NOT already be caught by
  // primary-language matching need to live here (e.g. Portuguese and Chinese,
  // whose shipped catalogs carry a region/script the bare language lacks).
  const VARIANT_FALLBACK = {
    'pt': 'pt-BR',
    'pt-pt': 'pt-BR',
    'zh': 'zh-Hans',
    'zh-hant': 'zh-Hans',
    'zh-tw': 'zh-Hans',
    'zh-hk': 'zh-Hans',
    'zh-mo': 'zh-Hans',
  };

  function isSupported(tag) {
    return SUPPORTED.indexOf(tag) !== -1;
  }

  // Resolve one requested tag to a shipped locale, or null if nothing fits.
  // Order: exact shipped tag → whole-tag variant policy → shipped primary
  // language → primary-language variant policy. Matching is case-insensitive
  // on lookup but always returns the registry's canonical casing.
  function matchTag(requested) {
    if (!requested) return null;
    const raw = String(requested).trim();
    if (!raw) return null;
    const lower = raw.toLowerCase();
    // exact (case-insensitive) shipped tag
    for (let i = 0; i < SUPPORTED.length; i++) {
      if (SUPPORTED[i].toLowerCase() === lower) return SUPPORTED[i];
    }
    // whole-tag variant policy
    if (VARIANT_FALLBACK[lower]) return VARIANT_FALLBACK[lower];
    // shipped primary language (e.g. fr-CA → fr)
    const primary = lower.split('-')[0];
    for (let i = 0; i < SUPPORTED.length; i++) {
      if (SUPPORTED[i].toLowerCase() === primary) return SUPPORTED[i];
    }
    // primary-language variant policy (e.g. pt-AO → pt → pt-BR)
    if (VARIANT_FALLBACK[primary]) return VARIANT_FALLBACK[primary];
    return null;
  }

  // REQ-PAP-107 / DET-PAP-075 resolution order:
  //   explicit stored preference → environment languages → English.
  // `stored` is a single tag (or falsy); `environment` is an ordered list of
  // preferred tags (navigator.languages-shaped). The first that resolves wins.
  function resolveLocale(opts) {
    opts = opts || {};
    const fromStored = matchTag(opts.stored);
    if (fromStored) return fromStored;
    const env = opts.environment || [];
    for (let i = 0; i < env.length; i++) {
      const m = matchTag(env[i]);
      if (m) return m;
    }
    return DEFAULT_LOCALE;
  }

  // --- 2. ICU MessageFormat subset formatter (DET-PAP-073/074) ---------------

  // Cache one Intl.PluralRules per locale — construction is not free and the
  // same few locales recur constantly.
  const PLURAL_RULES = {};
  function pluralCategory(locale, count) {
    // A hard, but recoverable, guard: if the platform lacks Intl.PluralRules for
    // a locale we still return a sane 'other' rather than throwing mid-render.
    try {
      if (!PLURAL_RULES[locale]) PLURAL_RULES[locale] = new Intl.PluralRules(locale);
      return PLURAL_RULES[locale].select(count);
    } catch (e) {
      return 'other';
    }
  }

  const NUMBER_FORMATS = {};
  function formatNumber(locale, n) {
    try {
      if (!NUMBER_FORMATS[locale]) NUMBER_FORMATS[locale] = new Intl.NumberFormat(locale);
      return NUMBER_FORMATS[locale].format(n);
    } catch (e) {
      return String(n);
    }
  }

  // Find the index of the '}' matching the '{' at `open`, honouring nesting.
  function matchBrace(s, open) {
    let depth = 0;
    for (let i = open; i < s.length; i++) {
      if (s[i] === '{') depth++;
      else if (s[i] === '}') {
        depth--;
        if (depth === 0) return i;
      }
    }
    return -1; // unbalanced; caller treats the rest as literal
  }

  // Render one message body. `count` is the plural count in scope (for `#`),
  // undefined at the top level.
  function renderBody(locale, body, params, count) {
    let out = '';
    let i = 0;
    while (i < body.length) {
      const ch = body[i];
      if (ch === '{') {
        const end = matchBrace(body, i);
        if (end === -1) { out += body.slice(i); break; }
        out += renderArg(locale, body.slice(i + 1, end), params, count);
        i = end + 1;
      } else if (ch === '#' && count !== undefined) {
        out += formatNumber(locale, count);
        i++;
      } else {
        out += ch;
        i++;
      }
    }
    return out;
  }

  // Render a single `{…}` argument's inner text (already stripped of the outer
  // braces). Three shapes:
  //   {name}                         → interpolate params.name
  //   {name, plural, cat {..} …}      → plural-select on params.name
  //   {name, select, key {..} …}      → exact-select on params.name
  function renderArg(locale, inner, params, count) {
    const firstComma = inner.indexOf(',');
    if (firstComma === -1) {
      const name = inner.trim();
      const v = params ? params[name] : undefined;
      return v === undefined || v === null ? '' : String(v);
    }
    const name = inner.slice(0, firstComma).trim();
    const rest = inner.slice(firstComma + 1);
    const secondComma = rest.indexOf(',');
    const type = (secondComma === -1 ? rest : rest.slice(0, secondComma)).trim();
    const options = secondComma === -1 ? '' : rest.slice(secondComma + 1);
    const value = params ? params[name] : undefined;

    if (type === 'plural' || type === 'select') {
      const branches = parseBranches(options);
      let chosen = null;
      if (type === 'plural') {
        const num = typeof value === 'number' ? value : Number(value);
        // Exact `=N` matches win over category matches (ICU semantics).
        if (branches['=' + num] !== undefined) chosen = branches['=' + num];
        else {
          const cat = pluralCategory(locale, num);
          chosen = branches[cat] !== undefined ? branches[cat] : branches.other;
        }
        return chosen === undefined || chosen === null
          ? '' : renderBody(locale, chosen, params, num);
      }
      // select
      const key = value === undefined || value === null ? '' : String(value);
      chosen = branches[key] !== undefined ? branches[key] : branches.other;
      return chosen === undefined || chosen === null
        ? '' : renderBody(locale, chosen, params, count);
    }

    // Unknown argument type — degrade to the raw value rather than throwing.
    return value === undefined || value === null ? '' : String(value);
  }

  // Parse `one {…} few {…} other {…}` (and `=0 {…}`) into { keyword: body }.
  function parseBranches(options) {
    const branches = {};
    let i = 0;
    const s = options;
    while (i < s.length) {
      // skip whitespace between branches
      while (i < s.length && /\s/.test(s[i])) i++;
      if (i >= s.length) break;
      // read a keyword up to the next '{'
      let j = i;
      while (j < s.length && s[j] !== '{') j++;
      if (j >= s.length) break; // malformed tail; ignore
      const keyword = s.slice(i, j).trim();
      const end = matchBrace(s, j);
      if (end === -1) break;
      branches[keyword] = s.slice(j + 1, end);
      i = end + 1;
    }
    return branches;
  }

  // Public entry: format an ICU-subset `pattern` for `locale` with `params`.
  // A plain string with no `{` returns unchanged (the common case). Never
  // throws for well-formed subset patterns; malformed patterns degrade to as
  // much literal text as can be recovered.
  function formatMessage(locale, pattern, params) {
    if (pattern == null) return '';
    const s = String(pattern);
    if (s.indexOf('{') === -1 && s.indexOf('#') === -1) return s;
    return renderBody(locale, s, params || {}, undefined);
  }

  // --- 3. Resolver bound to a catalog set + active locale (DET-PAP-074) ------

  // Look a key up in the active-locale catalog, falling back to the English
  // base for any key that is absent or empty (REQ-PAP-106). Returns the raw
  // pattern string, or null when the key exists in neither.
  // DET-PAP-425 (issue #1166): on Windows a `<key>@windows` entry holds the
  // Windows wording of `<key>`; it is tried first, in the active locale and
  // then in English, before the shared entry. No other platform reads one.
  function lookup(catalogs, active, key, platform) {
    if (platform === 'windows') {
      const variant = lookupExact(catalogs, active, key + '@windows');
      if (variant != null) return variant;
    }
    return lookupExact(catalogs, active, key);
  }
  function lookupExact(catalogs, active, key) {
    const cat = catalogs && catalogs[active];
    if (cat && Object.prototype.hasOwnProperty.call(cat, key) && cat[key] !== '') {
      return cat[key];
    }
    const base = catalogs && catalogs[DEFAULT_LOCALE];
    if (base && Object.prototype.hasOwnProperty.call(base, key) && base[key] !== '') {
      return base[key];
    }
    return null;
  }

  // `createI18n({ catalogs, locale, platform, dev })` → { t, has, locale, setLocale }.
  //   platform: 'macos' | 'windows' | 'other' (DET-PAP-425); default 'other'.
  //   t(key, params) resolves + formats, English-fallback, and — for a key
  //   missing from BOTH active and base — returns the key text itself (never an
  //   empty string, never a blank control). With `dev: true` the missing key is
  //   wrapped in brackets so it is loud in development.
  function createI18n(config) {
    config = config || {};
    const catalogs = config.catalogs || {};
    const dev = !!config.dev;
    let active = isSupported(config.locale) ? config.locale : DEFAULT_LOCALE;
    const platform = config.platform || 'other';

    function t(key, params) {
      const pattern = lookup(catalogs, active, key, platform);
      if (pattern == null) return dev ? '⟦' + key + '⟧' : key;
      return formatMessage(active, pattern, params);
    }
    function has(key) {
      return lookup(catalogs, active, key, platform) != null;
    }
    return {
      t: t,
      has: has,
      get locale() { return active; },
      setLocale: function (l) { active = isSupported(l) ? l : DEFAULT_LOCALE; return active; },
    };
  }

  // --- Locale store (DET-PAP-075) -------------------------------------------
  // Browser glue lives in app.js; this is the dependency-injected core.
  //   storage:      a localStorage-shaped object ({ getItem, setItem }) or null
  //   environment:  ordered preferred tags (navigator.languages-shaped)
  //   apply(tag):   invoked on init and on every set — app.js uses it to set
  //                 document.documentElement.lang and re-render the chrome.
  // An explicit set() persists the resolved tag, so it outranks the environment
  // on the next load (resolveLocale checks stored first) and survives restart.
  const STORAGE_KEY = 'papyrus.locale';

  function createLocaleStore(config) {
    config = config || {};
    const storage = config.storage || null;
    const environment = config.environment || [];
    const apply = typeof config.apply === 'function' ? config.apply : null;

    function readStored() {
      if (!storage) return null;
      try { return storage.getItem(STORAGE_KEY); } catch (e) { return null; }
    }

    let active = resolveLocale({ stored: readStored(), environment: environment });

    function set(tag) {
      const resolved = matchTag(tag) || DEFAULT_LOCALE;
      if (storage) {
        try { storage.setItem(STORAGE_KEY, resolved); } catch (e) { /* best-effort */ }
      }
      active = resolved;
      if (apply) apply(active);
      return active;
    }

    if (apply) apply(active);

    return {
      get: function () { return active; },
      set: set,
      STORAGE_KEY: STORAGE_KEY,
    };
  }

  return {
    REGISTRY: REGISTRY,
    SUPPORTED: SUPPORTED,
    DEFAULT_LOCALE: DEFAULT_LOCALE,
    VARIANT_FALLBACK: VARIANT_FALLBACK,
    STORAGE_KEY: STORAGE_KEY,
    isSupported: isSupported,
    matchTag: matchTag,
    resolveLocale: resolveLocale,
    pluralCategory: pluralCategory,
    formatNumber: formatNumber,
    formatMessage: formatMessage,
    createI18n: createI18n,
    createLocaleStore: createLocaleStore,
  };
});
