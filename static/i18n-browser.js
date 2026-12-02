// Papyrus — browser composition for the DOM-free localization runtime.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusI18nBrowser = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const ATTRIBUTE_BINDINGS = [
    ['data-i18n-title', 'title'],
    ['data-i18n-aria-label', 'aria-label'],
    ['data-i18n-placeholder', 'placeholder'],
  ];

  function create({ runtime, catalogs, storage, environment, document, IntlImpl, reload }) {
    const platformIntl = IntlImpl || Intl;
    // DET-PAP-425: the server marks the page with the platform it runs on.
    const platform = (document && document.documentElement && document.documentElement.dataset
      && document.documentElement.dataset.platform) || 'other';
    const i18n = runtime.createI18n({ catalogs, locale: runtime.DEFAULT_LOCALE, platform });
    const t = (key, params) => i18n.t(key, params);
    const has = key => i18n.has(key);
    const listeners = [];
    let dateTimeFormatter = null;
    let booted = false;

    function rebuildFormatters(locale) {
      try {
        dateTimeFormatter = new platformIntl.DateTimeFormat(locale, {
          dateStyle: 'medium', timeStyle: 'short',
        });
      } catch (_) {
        dateTimeFormatter = new platformIntl.DateTimeFormat(undefined, {
          dateStyle: 'medium', timeStyle: 'short',
        });
      }
    }

    function fmtDateTime(value) {
      return dateTimeFormatter.format(value);
    }

    function hydrate(root = document) {
      root.querySelectorAll('[data-i18n]').forEach(node => {
        node.textContent = t(node.getAttribute('data-i18n'));
      });
      for (const [dataAttribute, attribute] of ATTRIBUTE_BINDINGS) {
        root.querySelectorAll('[' + dataAttribute + ']').forEach(node => {
          node.setAttribute(attribute, t(node.getAttribute(dataAttribute)));
        });
      }
    }

    function apply(locale) {
      document.documentElement.lang = locale;
      i18n.setLocale(locale);
      rebuildFormatters(locale);
      if (!booted) return;
      hydrate(document);
      for (const listener of listeners) {
        try { listener(locale); } catch (_) { /* Isolate independent surfaces. */ }
      }
    }

    const localeStore = runtime.createLocaleStore({ storage, environment, apply });
    hydrate(document);
    booted = true;

    // DET-PAP-268: the language picker is composition-rendered and replaced on
    // every header render, so its population and change binding are one
    // re-runnable step the header render invokes against each fresh mount.
    function bindLanguagePicker(picker) {
      if (!picker) return;
      picker.innerHTML = '';
      for (const entry of runtime.REGISTRY) {
        const option = document.createElement('option');
        option.value = entry.tag;
        option.textContent = entry.name;
        option.dataset.flag = entry.tag;
        picker.appendChild(option);
      }
      picker.value = localeStore.get();
      picker.addEventListener('change', () => {
        localeStore.set(picker.value);
        reload();
      });
    }
    const picker = document.getElementById('language');
    if (picker) bindLanguagePicker(picker);

    return {
      t,
      has,
      fmtDateTime,
      hydrate,
      listen(listener) { listeners.push(listener); },
      localeStore,
      picker,
      bindLanguagePicker,
    };
  }

  return { ATTRIBUTE_BINDINGS, create };
});
