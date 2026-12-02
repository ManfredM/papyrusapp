// REQ-PAP-361 / DET-PAP-354: deterministic, self-contained preview projection.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusInlineAssets = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';
  function script(source, kind) {
    return '<script data-papyrus-inline-editor="' + kind + '">' +
      source.replace(/<\/script/gi, '<\\/script') + '</script>';
  }
  function inject(assets, options) {
    for (const key of ['tokens', 'components', 'signal', 'runtime']) {
      if (typeof assets?.[key] !== 'string' || !assets[key]) throw new TypeError('missing inline editor asset: ' + key);
    }
    const style = (source, kind) => '<style data-papyrus-inline-editor="' + kind + '">' + source.replace(/<\/style/gi, '<\\/style') + '</style>';
    const configuration = JSON.stringify(options).replace(/</g, '\\u003c');
    return {
      head: style(assets.tokens, 'tokens') + style(assets.components, 'components'),
      body: script(assets.signal, 'signal') + script(assets.runtime, 'runtime') +
        script('PapyrusInlineEditor.install(' + configuration + ');', 'install'),
    };
  }
  function imageAddresses(elements) {
    let index = 0;
    return elements.flatMap(element => {
      const anchor = element.getAttribute('data-papyrus-anchor');
      // Browser synthesis has no source address. Script/style do have source
      // positions although they deliberately have no commentable anchor.
      if (!anchor && !['SCRIPT', 'STYLE'].includes(element.tagName)) return [];
      index++;
      return anchor ? [{ anchor, id: 'p' + index }] : [];
    });
  }
  return { inject, imageAddresses };
});
