// GENERATED from design-system/flags.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Papyrus — flag icons for the language picker (issue #136).
// The design system owns this artwork like every other piece of app chrome:
// scripts/sync-design-system.sh generates static/flags.js from this file, the
// binary embeds that copy via include_str! and serves it at /flags.js, and the
// gallery loads it from its own root. Also emitted as individual assets under
// design-system/flags/ (regenerate with scripts/gen-flags.mjs).
//
// Original, simplified 4:3 (viewBox 0 0 20 15) flag artwork — deliberately not
// pulled from a third-party set, to stay clear of this repo's third-party asset
// tracking, and because a clean simplified rendition reads better at ~20px than
// full heraldry. Corners are rounded by CSS (.cselect-flag), not per-icon, so
// there are no colliding clip-path ids when the same flag renders twice.
//
// Keyed by BCP-47 tag matching the i18n registry. A flag stands next to its
// endonym in the menu, so it identifies rather than defines the language.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusFlags = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // A 5-point star (circumradius 1, pointing up, centred on the origin).
  const STAR = 'M0-1 .225-.309.951-.309.363.118.588.809 0 .382-.588.809-.363.118-.951-.309-.225-.309Z';
  function star(x, y, r, rot) {
    return '<path transform="translate(' + x + ' ' + y + ') scale(' + r + ')' +
      (rot ? ' rotate(' + rot + ')' : '') + '" d="' + STAR + '" fill="#FFDE00"/>';
  }

  // Inner markup per locale (without the outer <svg>).
  const INNER = {
    // United Kingdom (for English).
    en:
      '<rect width="20" height="15" fill="#012169"/>' +
      '<path d="M0 0 20 15M20 0 0 15" stroke="#fff" stroke-width="3"/>' +
      '<path d="M0 0 20 15M20 0 0 15" stroke="#C8102E" stroke-width="1.2"/>' +
      '<path d="M10 0V15M0 7.5H20" stroke="#fff" stroke-width="5"/>' +
      '<path d="M10 0V15M0 7.5H20" stroke="#C8102E" stroke-width="3"/>',
    // Spain (simplified, without the coat of arms).
    es:
      '<rect width="20" height="15" fill="#AA151B"/>' +
      '<rect y="3.75" width="20" height="7.5" fill="#F1BF00"/>',
    // France.
    fr:
      '<rect width="20" height="15" fill="#fff"/>' +
      '<rect width="6.667" height="15" fill="#0055A4"/>' +
      '<rect x="13.333" width="6.667" height="15" fill="#EF4135"/>',
    // Germany.
    de:
      '<rect width="20" height="15" fill="#000"/>' +
      '<rect y="5" width="20" height="5" fill="#DD0000"/>' +
      '<rect y="10" width="20" height="5" fill="#FFCE00"/>',
    // Brazil (simplified — rhombus, globe; without the constellation/banner).
    'pt-BR':
      '<rect width="20" height="15" fill="#009B3A"/>' +
      '<path d="M10 1.6 18.4 7.5 10 13.4 1.6 7.5Z" fill="#FEDF00"/>' +
      '<circle cx="10" cy="7.5" r="3.1" fill="#002776"/>',
    // Japan.
    ja:
      '<rect width="20" height="15" fill="#fff"/>' +
      '<circle cx="10" cy="7.5" r="4" fill="#BC002D"/>',
    // China (simplified — the five stars).
    'zh-Hans':
      '<rect width="20" height="15" fill="#DE2910"/>' +
      star(3.3, 3.4, 2.1, 0) +
      star(7.2, 1.6, 0.8, 20) +
      star(8.6, 3.2, 0.8, 45) +
      star(8.6, 5.4, 0.8, 70) +
      star(7.2, 7, 0.8, 20),
    // South Korea (taegeuk; trigrams simplified to solid bars).
    ko:
      '<rect width="20" height="15" fill="#fff"/>' +
      '<g transform="translate(10 7.5)">' +
      '<circle r="3.4" fill="#CD2E3A"/>' +
      '<path fill="#0047A0" d="M0-3.4A1.7 1.7 0 0 1 0 0 1.7 1.7 0 0 0 0 3.4 3.4 3.4 0 0 0 0-3.4Z"/>' +
      '</g>' +
      // four trigrams (solid 3-bar approximation) along the diagonals
      '<g fill="#000" transform="translate(3.4 2.4) rotate(33)">' +
      '<rect x="-1.4" y="-0.2" width="2.8" height="0.4"/><rect x="-1.4" y="-1" width="2.8" height="0.4"/><rect x="-1.4" y="0.6" width="2.8" height="0.4"/></g>' +
      '<g fill="#000" transform="translate(16.6 2.4) rotate(-33)">' +
      '<rect x="-1.4" y="-0.2" width="2.8" height="0.4"/><rect x="-1.4" y="-1" width="2.8" height="0.4"/><rect x="-1.4" y="0.6" width="2.8" height="0.4"/></g>' +
      '<g fill="#000" transform="translate(3.4 12.6) rotate(-33)">' +
      '<rect x="-1.4" y="-0.2" width="2.8" height="0.4"/><rect x="-1.4" y="-1" width="2.8" height="0.4"/><rect x="-1.4" y="0.6" width="2.8" height="0.4"/></g>' +
      '<g fill="#000" transform="translate(16.6 12.6) rotate(33)">' +
      '<rect x="-1.4" y="-0.2" width="2.8" height="0.4"/><rect x="-1.4" y="-1" width="2.8" height="0.4"/><rect x="-1.4" y="0.6" width="2.8" height="0.4"/></g>',
    // Russia.
    ru:
      '<rect width="20" height="15" fill="#fff"/>' +
      '<rect y="5" width="20" height="5" fill="#0039A6"/>' +
      '<rect y="10" width="20" height="5" fill="#D52B1E"/>',
  };

  // Full <svg> markup for a locale (trusted constant — safe to inject), or '' if
  // the locale has no flag.
  function markup(tag) {
    const inner = INNER[tag];
    if (!inner) return '';
    return '<svg class="cselect-flag" viewBox="0 0 20 15" width="20" height="15" ' +
      'role="img" aria-hidden="true" focusable="false">' + inner + '</svg>';
  }

  function has(tag) { return Object.prototype.hasOwnProperty.call(INNER, tag); }

  return { INNER: INNER, markup: markup, has: has };
});
