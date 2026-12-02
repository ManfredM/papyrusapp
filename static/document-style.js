// Papyrus — pure imported-document style recognition and projection.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusDocumentStyle = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const SELF_STYLED_MARK = 'data-papyrus-imported';
  const DESIGN_LAYER = 'papyrus-design';
  const SELF_STYLED_RESET = ':where([data-papyrus-body]){max-width:none;margin:0;padding:0}';
  const IMPORTED_STYLE_TAG = `<style\\b(?:[^>"']|"[^"]*"|'[^']*')*?\\b${SELF_STYLED_MARK}(?![-\\w])`;
  const ATTRIBUTE_SCAN = `(?:[^>"']|"[^"]*"|'[^']*')*`;
  const IMPORTED_STYLE_TEST = new RegExp(IMPORTED_STYLE_TAG, 'i');
  const IMPORTED_STYLE_RE = new RegExp(
    `${IMPORTED_STYLE_TAG}${ATTRIBUTE_SCAN}>[\\s\\S]*?<\\/style>[ \\t]*\\n?`, 'gi');

  function isSelfStyled(bodyHtml) {
    return IMPORTED_STYLE_TEST.test(bodyHtml);
  }

  function designStyleTag(bodyHtml, css) {
    if (!isSelfStyled(bodyHtml) || !css.trim()) return '<style>' + css + '</style>';
    const leading = (css.match(/^\s*(?:@charset\b[^;]*;|@import\b[^;]*;|\s+)*/i) || [''])[0];
    const rest = css.slice(leading.length);
    return '<style>' + leading + '@layer ' + DESIGN_LAYER + '{' + rest + '}\n'
      + SELF_STYLED_RESET + '</style>';
  }

  function stripImportedStyles(bodyHtml) {
    return bodyHtml.replace(IMPORTED_STYLE_RE, '');
  }

  return {
    SELF_STYLED_MARK,
    DESIGN_LAYER,
    SELF_STYLED_RESET,
    isSelfStyled,
    designStyleTag,
    stripImportedStyles,
  };
});
