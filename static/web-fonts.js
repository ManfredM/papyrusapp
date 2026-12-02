// Papyrus — web fonts a document links to (REQ-PAP-388 / DET-PAP-385, issue #1485).
// Pure: finds the https: font addresses in a document's @font-face rules and
// substitutes the ones Papyrus already holds with data: addresses, on the
// exact string about to be rendered. The stored document is never touched,
// and the content policy keeps refusing every address left as written.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusWebFonts = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const PREFERENCE_KEY = 'papyrus-web-fonts';
  const STYLE = /(<style\b[^>]*>)([\s\S]*?)(<\/style\s*>)/gi;
  const FONT_FACE = /@font-face\s*\{[^}]*\}/gi;
  const URL_VALUE = /url\(\s*(["']?)(https:\/\/[^"')\s]+)\1\s*\)/gi;
  const HOST = /^[a-z0-9.-]{1,253}$/;

  function sourceOf(address) {
    try {
      const url = new URL(address);
      return url.protocol === 'https:' && url.hostname ? url.hostname.toLowerCase() : null;
    } catch (_) { return null; }
  }

  // Apply `edit` to the CSS of every @font-face rule: the whole text when it
  // is CSS, otherwise only the content of each <style> element.
  function eachFontFace(text, css, edit) {
    const value = String(text ?? '');
    const inCss = (sheet) => sheet.replace(FONT_FACE, (rule) => edit(rule));
    if (css) return inCss(value);
    return value.replace(STYLE, (whole, open, sheet, close) => open + inCss(sheet) + close);
  }

  /** Distinct `{url, source}` pairs, in document order. */
  function sources(text, options = {}) {
    const found = [];
    const seen = new Set();
    eachFontFace(text, options.css, (rule) => {
      rule.replace(URL_VALUE, (match, quote, address) => {
        const source = sourceOf(address);
        if (source && !seen.has(address)) { seen.add(address); found.push({ url: address, source }); }
        return match;
      });
      return rule;
    });
    return found;
  }

  /** Replace each address `fonts` holds (address → data: address); nothing else changes. */
  function substitute(text, fonts, options = {}) {
    const held = fonts instanceof Map ? fonts : new Map(Object.entries(fonts || {}));
    if (!held.size) return String(text ?? '');
    return eachFontFace(text, options.css, (rule) => rule.replace(URL_VALUE, (match, quote, address) =>
      held.has(address) ? 'url("' + held.get(address) + '")' : match));
  }

  /** Mirrors the server rule; anything malformed permits nothing. */
  function parsePreference(value) {
    const none = { always: false, sources: [] };
    if (value == null) return none;
    let parsed;
    try { parsed = typeof value === 'string' ? JSON.parse(value) : value; } catch (_) { return none; }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return none;
    const keys = Object.keys(parsed).sort().join(',');
    if (keys !== 'always,sources' || typeof parsed.always !== 'boolean' || !Array.isArray(parsed.sources)) return none;
    if (!parsed.sources.every((source) => typeof source === 'string' && HOST.test(source))) return none;
    if (new Set(parsed.sources).size !== parsed.sources.length) return none;
    return { always: parsed.always, sources: parsed.sources.slice() };
  }

  function permitted(preference, source) {
    return Boolean(preference && (preference.always || preference.sources.includes(source)));
  }

  function serialize(preference) {
    return JSON.stringify({ always: Boolean(preference.always), sources: preference.sources.slice() });
  }

  return { PREFERENCE_KEY, sources, substitute, parsePreference, permitted, serialize };
});
