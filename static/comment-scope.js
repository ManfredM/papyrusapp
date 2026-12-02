// Papyrus — comment-target resolver (issue #15, DET-PAP-031, REQ-PAP-056).
// Served at /comment-scope.js, embedded in the binary via include_str!, loaded
// before app.js in the editor page AND pulled into the sandboxed canvas srcdoc
// (a parser-blocking <script src>) ahead of the inline comment helper.
//
// PURE + TESTABLE. The one exported entry, `pickCommentTarget`, is a pure map
// from (hovered node, body root, a `getDisplay` accessor, widen flag) to the
// element a comment should attach to — or null. The browser passes
// `el => getComputedStyle(el).display` as `getDisplay`; the unit test passes a
// shim, so the semantic walk is exercised without a layout engine (the same
// dependency-injection pattern markdown.js uses for its `doc` factory).
// tests/comment-scope.test.mjs pins the behaviour (UT-PAP-037…040).
//
// The rule: anchor to the NEAREST block-level content element under the pointer,
// at any nesting depth — climbing through inline/phrasing wrappers to reach one
// and through pass-through layout wrappers so a paragraph nested inside a card,
// grid, or <section> is the target, not the wrapper. Non-content nodes
// (script/style/link/template) are never targets; <body>/<html> and blank space
// resolve to null. Alt (widen) climbs one block level to the containing unit.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusCommentScope = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Tags that are never a comment target: non-content (script/style/…) or the
  // document roots. Climbed through (they never stop the walk), never returned.
  const SKIP = { SCRIPT: 1, STYLE: 1, LINK: 1, TEMPLATE: 1, HEAD: 1, META: 1, TITLE: 1, BASE: 1 };

  // Replaced browsing contexts and media are standalone, atomic document
  // content even when the browser gives them an inline/inline-block display.
  // In particular, events inside an <iframe> cannot bubble into its parent
  // document, so the editor also supplies an external embed affordance; this
  // rule makes the element itself a stable semantic target whenever its box is
  // reached (including from that affordance).
  const ATOMIC = { IFRAME: 1, VIDEO: 1, AUDIO: 1, OBJECT: 1, EMBED: 1, CANVAS: 1 };

  // Is `el` laid out as a block-ish box — a sensible standalone comment unit?
  // `getDisplay` returns the computed `display` string.
  function isBlockLevel(el, getDisplay) {
    if (!el || el.nodeType !== 1) return false;
    const d = getDisplay(el) || '';
    return d === 'block' || d === 'list-item' || d === 'flex' ||
      d === 'grid' || d === 'flow-root' || d === 'table' || d.indexOf('table') === 0;
  }

  function isAtomicContent(el) {
    return !!(el && el.nodeType === 1 && ATOMIC[el.tagName]);
  }

  // Nearest ancestor-or-self of `start` that is a block-level content element,
  // bounded by `body`: stops at (and never returns) `body`/`html`, climbs
  // through SKIP nodes, returns the first block-level element it meets, or null
  // if it reaches `body` without one.
  function nearestBlock(start, body, getDisplay) {
    let el = start;
    while (el && el !== body && el.nodeType === 1) {
      if (!SKIP[el.tagName] && isAtomicContent(el)) return el;
      if (!SKIP[el.tagName] && isBlockLevel(el, getDisplay)) return el;
      el = el.parentElement;
    }
    return null;
  }

  // Resolve the element a comment should attach to.
  //   node      — the hovered node (element or text node)
  //   body      — the document body (the walk's upper bound)
  //   getDisplay — el => computed `display` string
  //   widen     — when true, climb one block level to the containing unit (Alt)
  // Returns an Element, or null (blank space / body / a bare non-content node),
  // in which case the caller unhighlights rather than selecting the whole page.
  function pickCommentTarget(node, body, getDisplay, widen) {
    if (!node || !body) return null;
    let start = node;
    if (start.nodeType !== 1) start = start.parentElement; // text node → its element
    let target = nearestBlock(start, body, getDisplay);
    if (!target) return null;
    if (widen && target.parentElement && target.parentElement !== body) {
      const up = nearestBlock(target.parentElement, body, getDisplay);
      if (up) target = up;
    }
    return target;
  }

  return { pickCommentTarget, isBlockLevel, isAtomicContent };
});
