// Minimal Signal Guest UI controller for encrypted fill-and-return drops
// (REQ-PAP-452, SYS-PAP-254, DET-PAP-476, REQ-PAP-106, issue #2055, issue #2090).
// Composes exclusively from Signal design-system components inside the rail-free
// Papyrus workspace shell with zero Library, Vault, Settings, or model-picker chrome.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusDropGuest = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const DOWNLOAD_PAPYRUS_URL = 'https://papyrusapp.net';
  const LOCALE_STORAGE_KEY = 'papyrus-drop-guest-locale';

  const FALLBACK_EN = {
    'dropGuest.pageTitle': 'Papyrus — Encrypted Document',
    'dropGuest.downloadPapyrus': 'Download Papyrus',
    'dropGuest.downloadPapyrusAria': 'Download Papyrus from papyrusapp.net (opens in a new tab)',
    'dropGuest.fromSender': 'From {sender}',
    'dropGuest.modeFillOpen': 'Fill open parts',
    'dropGuest.modeFullEdit': 'Full edit',
    'dropGuest.languageLabel': 'Language',
    'dropGuest.privacySummary': 'Privacy & encryption',
    'dropGuest.privacyLocalTitle': 'Stays on your computer',
    'dropGuest.privacyLocalBody': 'Your browser decrypts this document locally on your device. Any unfinished answers stay encrypted in this browser tab only and are erased when you return the document.',
    'dropGuest.privacyTransferTitle': 'Transferred fully encrypted',
    'dropGuest.privacyTransferBody': 'Both the original document and your completed response travel end-to-end encrypted. Papyrus servers never have the key and cannot read the document or what you enter.',
    'dropGuest.privacyAiTitle': 'When AI help is used',
    'dropGuest.privacyAiEnabledBody': '{sender} included optional AI assistance ({provider} · {model}). Only the questions you type and the document content needed to answer are sent to that AI provider when you use the helper. Your AI chat stays in your browser, is never sent back to {sender}, and is discarded on return.',
    'dropGuest.privacyAiDisabledBody': 'No AI assistant is attached to this document. Nothing you view or enter is sent to any AI provider.',
    'dropGuest.loadingTitle': 'Opening encrypted document',
    'dropGuest.loadingProgress': 'Checking document link',
    'dropGuest.errorTitle': 'This encrypted document cannot be opened',
    'dropGuest.errorBannerTitle': 'Link unavailable',
    'dropGuest.errorIncomplete': 'This link is incomplete or missing its decryption secret.',
    'dropGuest.errorAlreadyReturned': 'This document has already been returned.',
    'dropGuest.errorStatus': 'This link is {status}.',
    'dropGuest.unlockTitle': 'Unlock encrypted document',
    'dropGuest.unlockSupporting': 'Your browser decrypts this document locally. Papyrus servers cannot read its contents or your answers.',
    'dropGuest.unlockLabel': 'Enter the unlock code sent separately',
    'dropGuest.unlockButton': 'Unlock document',
    'dropGuest.unlockProgress': 'Decrypting document',
    'dropGuest.unlockAttemptsRemaining': 'Incorrect unlock code. {count} attempt(s) remaining before this link locks.',
    'dropGuest.aiHeading': 'AI Helper',
    'dropGuest.aiConsentTitle': 'Private AI helper provided by {sender}',
    'dropGuest.aiConsentDetail': 'Provided via {provider} ({model}), up to {max} turns. Your AI conversation stays in your browser and is discarded when you return — it is never sent back to {sender}.',
    'dropGuest.aiConsentButton': 'Use AI Helper',
    'dropGuest.aiComposerPlaceholder': 'Ask AI to help fill out this document…',
    'dropGuest.aiExhaustedPlaceholder': 'AI turn allowance reached.',
    'dropGuest.aiTurnsRemaining': '{remaining} of {max} AI turns remaining',
    'dropGuest.aiAllowanceUsed': 'Allowance used',
    'dropGuest.aiWorking': 'Asking AI helper…',
    'dropGuest.aiSend': 'Send',
    'dropGuest.toolbarStatus': 'Encrypted on your device · Nothing is sent until you return',
    'dropGuest.returnButton': 'Return to {sender}',
    'dropGuest.returnDialogTitle': 'Return to {sender}',
    'dropGuest.returnPrivacyTitle': 'Your AI conversation stays private',
    'dropGuest.returnPrivacyDetail': 'Only your document answers and optional note are encrypted and sent back. Your AI chat is never included.',
    'dropGuest.returnNoteLabel': 'Optional note for {sender}',
    'dropGuest.returnNotePlaceholder': 'Add a short note (optional)…',
    'dropGuest.returnCancel': 'Cancel',
    'dropGuest.returnConfirm': 'Send return now',
    'dropGuest.returnProgress': 'Sealing and sending your response',
    'dropGuest.returnedTitle': 'Returned safely to {sender}',
    'dropGuest.returnedSupporting': 'Your encrypted answers were sent back. Local drafts and any AI chat in this tab have been cleared.',
    'dropGuest.downloadCopy': 'Download local copy (HTML)',
    'dropGuest.responsePlaceholder': 'Type your response…',
  };

  function interpolateFallback(template, params) {
    return String(template || '').replace(/\{([a-zA-Z0-9_]+)\}/g, (_, key) =>
      (params && params[key] != null ? String(params[key]) : `{${key}}`),
    );
  }

  function createGuestI18n(win, doc) {
    const runtime = win?.PapyrusI18n;
    const catalogs = win?.PapyrusLocales;
    if (runtime && catalogs && typeof runtime.createI18n === 'function') {
      const storage = (() => {
        try { return win.localStorage; } catch (_) { return null; }
      })();
      let stored = null;
      try { stored = storage?.getItem?.(LOCALE_STORAGE_KEY) || null; } catch (_) {}
      const env = Array.isArray(win?.navigator?.languages) && win.navigator.languages.length
        ? win.navigator.languages
        : (win?.navigator?.language ? [win.navigator.language] : []);
      const initial = runtime.resolveLocale({ stored, environment: env });
      const engine = runtime.createI18n({ catalogs, locale: initial, platform: 'other' });
      if (doc?.documentElement) doc.documentElement.lang = initial;
      return {
        registry: () => runtime.REGISTRY,
        getLocale: () => engine.locale,
        setLocale: (next) => {
          const resolved = runtime.resolveLocale({ stored: next, environment: env });
          engine.setLocale(resolved);
          try { storage?.setItem?.(LOCALE_STORAGE_KEY, resolved); } catch (_) {}
          if (doc?.documentElement) doc.documentElement.lang = resolved;
          return resolved;
        },
        t: (key, params) => {
          if (engine.has(key)) return engine.t(key, params);
          const fb = FALLBACK_EN[key];
          return fb ? interpolateFallback(fb, params) : engine.t(key, params);
        },
      };
    }
    return {
      registry: () => [{ tag: 'en', name: 'English' }],
      getLocale: () => 'en',
      setLocale: () => 'en',
      t: (key, params) => interpolateFallback(FALLBACK_EN[key] || key, params),
    };
  }

  function isPlainObject(v) {
    return Boolean(v) && typeof v === 'object' && !Array.isArray(v);
  }

  function escapeJsonForHtml(value) {
    return JSON.stringify(value).replace(/</g, '\\u003c').replace(/>/g, '\\u003e');
  }

  function stripShareBanner(html, searchFrom = 0) {
    let source = String(html || '');
    const bannerStart = source.indexOf('<div data-papyrus-share-banner', searchFrom);
    if (bannerStart >= 0) {
      const bannerEnd = source.indexOf('</div>', bannerStart);
      if (bannerEnd >= 0) {
        source = source.slice(0, bannerStart) + source.slice(bannerEnd + '</div>'.length);
      }
    }
    return source;
  }

  function stripDropBannersAndRuntime(html) {
    let source = String(html || '');
    source = source.replace(/<script\b[^>]*\bdata-papyrus-state-runtime\b[^>]*>[\s\S]*?<\/script>/gi, '');
    source = source.replace(/<noscript\b[^>]*\bdata-papyrus-noscript\b[^>]*>[\s\S]*?<\/noscript>/gi, '');
    source = source.replace(/<meta\b[^>]*\bhttp-equiv\s*=\s*(?:"Content-Security-Policy"|'Content-Security-Policy'|Content-Security-Policy)[^>]*>/gi, '');
    const bodyIdx = source.search(/<body\b[^>]*>/i);
    return stripShareBanner(source, bodyIdx < 0 ? 0 : bodyIdx);
  }

  function extractEmbeddedState(html) {
    const match = /<script\b[^>]*\bdata-papyrus-state\b[^>]*>([\s\S]*?)<\/script>/i.exec(String(html || ''));
    if (!match) return {};
    try {
      const parsed = JSON.parse(match[1].trim() || '{}');
      return isPlainObject(parsed) ? parsed : {};
    } catch (_) {
      return {};
    }
  }

  function isExecutableScriptAttrs(attrs) {
    const typeMatch = /\btype\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(String(attrs || ''));
    if (!typeMatch) return true;
    const mime = String(typeMatch[1] ?? typeMatch[2] ?? typeMatch[3] ?? '').toLowerCase().trim();
    return !mime || ['text/javascript', 'application/javascript', 'module'].includes(mime);
  }

  function extractPreservedBodyScripts(html) {
    const source = String(html || '');
    let stateScript = '';
    let stateRuntimeScript = '';
    const authorScripts = [];
    const re = /<script\b([^>]*)>([\s\S]*?)<\/script>/gi;
    let m;
    while ((m = re.exec(source)) !== null) {
      const full = m[0];
      const attrs = m[1] || '';
      if (/\bdata-papyrus-state-runtime\b/i.test(attrs)) {
        if (!stateRuntimeScript) stateRuntimeScript = full;
        continue;
      }
      if (/\bdata-papyrus-state\b/i.test(attrs)) {
        if (!stateScript) stateScript = full;
        continue;
      }
      if (!isExecutableScriptAttrs(attrs)) continue;
      const srcMatch = /\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attrs);
      if (srcMatch) {
        const rawSrc = String(srcMatch[1] ?? srcMatch[2] ?? srcMatch[3] ?? '').trim();
        if (
          !rawSrc
          || rawSrc.includes('canvas-script-runner.js')
          || rawSrc.includes('drop-frame-host.js')
          || rawSrc.includes('reader-view.js')
        ) {
          continue;
        }
      }
      authorScripts.push(full);
    }
    return { stateScript, stateRuntimeScript, authorScripts };
  }

  function hasExecutableScript(html) {
    const re = /<script\b([^>]*)>[\s\S]*?<\/script>/gi;
    let m;
    while ((m = re.exec(String(html || ''))) !== null) {
      const attrs = m[1] || '';
      if (/\bdata-papyrus-state\b/i.test(attrs) || /\bdata-papyrus-state-runtime\b/i.test(attrs)) continue;
      if (isExecutableScriptAttrs(attrs)) return true;
    }
    return false;
  }

  function mergeBodyIntoCanonicalHtml(canonicalHtml, bodyHtml, { preserveStateRuntime = false } = {}) {
    const canon = String(canonicalHtml || '');
    const rawFrag = String(bodyHtml || '');
    if (!rawFrag.trim()) return canon;

    const bodyOpen = /<body\b[^>]*>/i.exec(canon);
    const bodyCloseIdx = canon.toLowerCase().lastIndexOf('</body>');
    const canonInner = bodyOpen && bodyCloseIdx > bodyOpen.index + bodyOpen[0].length
      ? canon.slice(bodyOpen.index + bodyOpen[0].length, bodyCloseIdx)
      : canon;
    const { stateScript, stateRuntimeScript, authorScripts } = extractPreservedBodyScripts(canonInner);

    if (/<html\b/i.test(rawFrag) && /<head\b/i.test(rawFrag)) {
      const docExtra = [];
      if (preserveStateRuntime && stateRuntimeScript && !/<script\b[^>]*\bdata-papyrus-state-runtime\b/i.test(rawFrag)) {
        docExtra.push(stateRuntimeScript);
      }
      if (!hasExecutableScript(rawFrag) && authorScripts.length) {
        docExtra.push(...authorScripts);
      }
      if (docExtra.length) {
        const fragClose = rawFrag.toLowerCase().lastIndexOf('</body>');
        if (fragClose >= 0) {
          return `${rawFrag.slice(0, fragClose)}\n${docExtra.join('\n')}\n${rawFrag.slice(fragClose)}`;
        }
        return `${rawFrag}\n${docExtra.join('\n')}`;
      }
      return rawFrag;
    }

    let frag = rawFrag;
    const fragBodyOpen = /<body\b[^>]*>/i.exec(frag);
    const fragBodyCloseIdx = frag.toLowerCase().lastIndexOf('</body>');
    if (fragBodyOpen && fragBodyCloseIdx >= fragBodyOpen.index + fragBodyOpen[0].length) {
      frag = frag.slice(fragBodyOpen.index + fragBodyOpen[0].length, fragBodyCloseIdx);
    }

    const extra = [];
    if (stateScript && !/<script\b[^>]*\bdata-papyrus-state\b/i.test(frag)) {
      extra.push(stateScript);
    }
    if (preserveStateRuntime && stateRuntimeScript && !/<script\b[^>]*\bdata-papyrus-state-runtime\b/i.test(frag)) {
      extra.push(stateRuntimeScript);
    }
    if (!hasExecutableScript(frag) && authorScripts.length) {
      extra.push(...authorScripts);
    }
    const trailing = extra.length ? `\n${extra.join('\n')}` : '';

    if (bodyOpen && bodyCloseIdx >= bodyOpen.index + bodyOpen[0].length) {
      const openEnd = bodyOpen.index + bodyOpen[0].length;
      return `${canon.slice(0, openEnd)}\n${frag}${trailing}\n${canon.slice(bodyCloseIdx)}`;
    }
    return `${frag}${trailing}`;
  }

  function buildDropFrameSrcdoc({
    html = '',
    appOrigin = '',
    editMode = 'fill_open_parts',
    openPolicy = { default_all_slices: false, slices: [], text_anchors: [] },
    state = {},
    text = {},
    placeholder = 'Type here…',
  } = {}) {
    const baseOrigin = String(appOrigin || '').replace(/\/+$/, '');
    const assetUrl = (path) => (baseOrigin ? `${baseOrigin}${path}` : path);

    const embeddedState = extractEmbeddedState(html);
    const mergedState = { ...cloneJson(embeddedState), ...cloneJson(state || {}) };
    let source = stripDropBannersAndRuntime(html);

    source = source.replace(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi, (full, attrs, code) => {
      if (/\bdata-papyrus-state\b/i.test(attrs)) {
        return `<script${attrs}>${escapeJsonForHtml(mergedState)}</script>`;
      }
      if (!isExecutableScriptAttrs(attrs)) return full;
      const srcMatch = /\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attrs);
      const typeMatch = /\btype\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attrs);
      const isModule = typeMatch && String(typeMatch[1] ?? typeMatch[2] ?? typeMatch[3] ?? '').toLowerCase().trim() === 'module';
      const cleanAttrs = attrs
        .replace(/\s*\btype\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '')
        .replace(/\s*\bsrc\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '')
        .replace(/\s*\bnonce\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '');
      const moduleAttr = isModule ? ' data-papyrus-module="1"' : '';
      if (srcMatch) {
        const rawSrc = String(srcMatch[1] ?? srcMatch[2] ?? srcMatch[3] ?? '').trim();
        if (!rawSrc || rawSrc.includes('canvas-script-runner.js')) return '';
        let absSrc = '';
        if (rawSrc.startsWith('/') && !rawSrc.startsWith('//')) {
          absSrc = assetUrl(rawSrc);
        } else if (baseOrigin && rawSrc.startsWith(`${baseOrigin}/`)) {
          absSrc = rawSrc;
        } else {
          // Drop third-party script origins under strict guest CSP.
          return '';
        }
        return `<script type="application/x-papyrus-script" data-papyrus-src="${escapeHtml(absSrc)}"${moduleAttr}${cleanAttrs}></script>`;
      }
      return `<script type="application/x-papyrus-script"${moduleAttr}${cleanAttrs}>${code}</script>`;
    });

    const configPayload = {
      parentOrigin: baseOrigin || '*',
      editMode: editMode === 'full_edit' ? 'full_edit' : 'fill_open_parts',
      openPolicy: openPolicy || { default_all_slices: false, slices: [], text_anchors: [] },
      state: mergedState,
      text: cloneJson(text || {}),
      placeholder: String(placeholder || 'Type here…'),
    };
    const headStart = [
      `<link rel="stylesheet" href="${escapeHtml(assetUrl('/tokens.css'))}">`,
      `<link rel="stylesheet" href="${escapeHtml(assetUrl('/components.css'))}">`,
      `<script id="papyrus-drop-frame-config" type="application/json">${escapeJsonForHtml(configPayload)}</script>`,
      `<script src="${escapeHtml(assetUrl('/reader-view.js'))}"></script>`,
      `<script src="${escapeHtml(assetUrl('/web/drop-frame-host.js'))}"></script>`,
    ].join('\n');
    const runnerTag = `<script src="${escapeHtml(assetUrl('/web/canvas-script-runner.js'))}"></script>`;

    if (!/<html\b/i.test(source)) {
      return `<!doctype html><html><head><meta charset="utf-8">${headStart}</head><body>${source}${runnerTag}</body></html>`;
    }
    const headMatch = /<head\b[^>]*>/i.exec(source);
    if (headMatch) {
      source = `${source.slice(0, headMatch.index + headMatch[0].length)}\n${headStart}\n${source.slice(headMatch.index + headMatch[0].length)}`;
    } else {
      const htmlMatch = /<html\b[^>]*>/i.exec(source);
      if (htmlMatch) {
        source = `${source.slice(0, htmlMatch.index + htmlMatch[0].length)}\n<head><meta charset="utf-8">${headStart}</head>\n${source.slice(htmlMatch.index + htmlMatch[0].length)}`;
      }
    }
    const bodyCloseIdx = source.toLowerCase().lastIndexOf('</body>');
    if (bodyCloseIdx >= 0) {
      return `${source.slice(0, bodyCloseIdx)}${runnerTag}${source.slice(bodyCloseIdx)}`;
    }
    return `${source}${runnerTag}`;
  }

  function cloneJson(v) {
    try { return JSON.parse(JSON.stringify(v)); } catch (_) { return {}; }
  }

  function escapeHtml(text) {
    return String(text || '')
      .replaceAll('&', '&amp;')
      .replaceAll('<', '&lt;')
      .replaceAll('>', '&gt;')
      .replaceAll('"', '&quot;')
      .replaceAll("'", '&#39;');
  }

  function isRealSenderName(name, fingerprint = '') {
    const trimmed = String(name || '').trim();
    if (!trimmed) return false;
    if (fingerprint && trimmed.toLowerCase() === String(fingerprint).trim().toLowerCase()) return false;
    if (/^[0-9a-f]{64}$/i.test(trimmed)) return false;
    return true;
  }

  function senderDisplayName(bundle) {
    if (isRealSenderName(bundle?.sender_name, bundle?.sender_fingerprint)) {
      return String(bundle.sender_name).trim();
    }
    return 'Sender';
  }

  function sliceAllowed(openPolicy, slice) {
    if (!slice || typeof slice !== 'string' || slice.length > 128) return false;
    if (openPolicy?.default_all_slices) return true;
    const first = slice.split('.')[0];
    if (!first) return false;
    return Array.isArray(openPolicy?.slices) && (openPolicy.slices.includes(first) || openPolicy.slices.includes(slice));
  }

  function anchorAllowed(openPolicy, anchor) {
    return Boolean(anchor && Array.isArray(openPolicy?.text_anchors) && openPolicy.text_anchors.includes(anchor));
  }

  function filterEntriesByPolicy(editMode, openPolicy, proposedState = {}, proposedText = {}) {
    const acceptedState = {};
    const rejectedSlices = [];
    for (const [k, v] of Object.entries(proposedState || {})) {
      if (editMode === 'full_edit' || sliceAllowed(openPolicy, k)) {
        acceptedState[k] = v;
      } else {
        rejectedSlices.push(k);
      }
    }
    const acceptedText = {};
    const rejectedAnchors = [];
    for (const [anchor, val] of Object.entries(proposedText || {})) {
      if (editMode === 'full_edit' || anchorAllowed(openPolicy, anchor)) {
        acceptedText[anchor] = String(val ?? '');
      } else {
        rejectedAnchors.push(anchor);
      }
    }
    return { acceptedState, acceptedText, rejectedSlices, rejectedAnchors };
  }

  function parseAiEntries(replyText) {
    const text = String(replyText || '');
    const m = /<papyrus-entries>([\s\S]*?)<\/papyrus-entries>/i.exec(text);
    if (!m) return { entries: null, visibleText: text.trim() };
    let parsed = null;
    try {
      parsed = JSON.parse(m[1].trim());
    } catch (_) {
      parsed = null;
    }
    const visibleText = `${text.slice(0, m.index)}${text.slice(m.index + m[0].length)}`.trim();
    return { entries: parsed && typeof parsed === 'object' ? parsed : null, visibleText };
  }

  function parseAiDocument(replyText) {
    const text = String(replyText || '');
    const m = /<papyrus-document>([\s\S]*?)<\/papyrus-document>/i.exec(text);
    if (!m) return { documentHtml: null, visibleText: text.trim() };
    const visibleText = `${text.slice(0, m.index)}${text.slice(m.index + m[0].length)}`.trim();
    return { documentHtml: m[1].trim(), visibleText };
  }

  function extractDeltaText(provider, payload) {
    if (!payload || typeof payload !== 'object') return '';
    if (provider === 'anthropic') {
      if (payload.type === 'content_block_delta' && payload.delta?.type === 'text_delta') {
        return payload.delta.text || '';
      }
      if (Array.isArray(payload.content)) {
        return payload.content.map((c) => c.text || '').join('');
      }
      return '';
    }
    const choice = Array.isArray(payload.choices) ? payload.choices[0] : null;
    if (choice?.delta?.content) return choice.delta.content;
    if (choice?.message?.content) return choice.message.content;
    return '';
  }

  async function readAiReplyText(response, provider) {
    const ct = (response.headers?.get?.('content-type') || '').toLowerCase();
    const raw = await response.text();
    if (!ct.includes('text/event-stream') && !raw.includes('\ndata:') && !raw.startsWith('data:')) {
      try {
        const json = JSON.parse(raw);
        return extractDeltaText(provider, json) || String(json?.text || json?.reply || raw);
      } catch (_) {
        return raw;
      }
    }
    let assembled = '';
    for (const line of raw.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (!trimmed.startsWith('data:')) continue;
      const data = trimmed.slice(5).trim();
      if (!data || data === '[DONE]') continue;
      try {
        assembled += extractDeltaText(provider, JSON.parse(data));
      } catch (_) {}
    }
    return assembled;
  }

  function formatFormFieldsSummary(formFields) {
    if (!Array.isArray(formFields) || formFields.length === 0) return 'none detected';
    const filledCount = formFields.filter((f) => f && f.filled).length;
    const summaryList = formFields.map((f) => ({
      key: f.key,
      label: f.label,
      type: f.type,
      required: Boolean(f.required),
      disabled: Boolean(f.disabled),
      filled: Boolean(f.filled),
      value: f.value,
    }));
    return `${filledCount} of ${formFields.length} fields filled\n${JSON.stringify(summaryList, null, 2)}`;
  }

  function buildGuestSystemPrompt(bundle, state = {}, text = {}, bodyHtml = '', formFields = []) {
    const sender = senderDisplayName(bundle);
    const liveHtml = String(bodyHtml || '').trim() || String(bundle?.canonical_html || '');
    const fieldSummary = formatFormFieldsSummary(formFields);
    const runtimeNote = 'Important: interactive document scripts do not execute in the guest preview, so static template counters or placeholder notices inside the raw HTML (such as "0 of 0" or "Nothing filled in yet") may be stale. Always rely on "Current form field values", "Current entered state", and "Current entered open text" below as the authoritative live ground truth of what the recipient has filled in.';

    if (bundle.edit_mode === 'fill_open_parts') {
      return [
        `You are helping a recipient complete "${bundle.title}" sent by ${sender}.`,
        'This document is in FILL-OPEN-PARTS mode. You may read the document to explain questions,',
        'but you may ONLY update the open slices and open text anchors listed below.',
        `Allowed state slices (${bundle.open_policy.default_all_slices ? 'any non-empty slice' : (bundle.open_policy.slices || []).join(', ') || 'none'}).`,
        `Allowed open text anchors: ${(bundle.open_policy.text_anchors || []).join(', ') || 'none'}.`,
        runtimeNote,
        `Current form field values:\n${fieldSummary}`,
        `Current entered state: ${JSON.stringify(state)}`,
        `Current entered open text: ${JSON.stringify(text)}`,
        `Document HTML:\n${bundle.canonical_html}`,
        '',
        'When filling or updating fields/text for the user, emit ONLY the changed allowed entries inside:',
        '<papyrus-entries>{"state":{"slice":"value"},"text":{"anchor":"text"}}</papyrus-entries>',
        'followed by a concise plain-language Markdown summary.',
      ].join('\n');
    }
    return [
      `You are helping a recipient edit and complete "${bundle.title}" sent by ${sender}.`,
      runtimeNote,
      `Current form field values:\n${fieldSummary}`,
      `Current entered state: ${JSON.stringify(state)}`,
      `Current entered open text: ${JSON.stringify(text)}`,
      `Current document HTML:\n${liveHtml}`,
      '',
      'When filling or updating form fields/entries, emit ONLY the changed entries inside:',
      '<papyrus-entries>{"state":{"fieldKey":"value"},"text":{"anchor":"text"}}</papyrus-entries>',
      'When editing document prose or HTML structure directly, emit the updated body HTML inside:',
      '<papyrus-document>...</papyrus-document>',
      'followed by a concise plain-language Markdown summary.',
    ].join('\n');
  }

  function renderMessageBubble(doc, msg, markdownApi = null) {
    const isUser = msg?.role === 'user';
    const hasMarkdown = Boolean(markdownApi && typeof markdownApi.renderMarkdown === 'function');
    const bubble = doc.createElement('div');
    bubble.className = (isUser ? 'msg user' : 'msg assistant') + (hasMarkdown ? ' md' : '');
    const content = String(msg?.content ?? '');
    if (hasMarkdown) {
      const rendered = markdownApi.renderMarkdown(doc, content);
      if (typeof bubble.replaceChildren === 'function') bubble.replaceChildren(rendered);
      else bubble.appendChild(rendered);
    } else {
      bubble.textContent = content;
    }
    return bubble;
  }

  function escapeRegExp(str) {
    return String(str || '').replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  }

  function upsertEmbeddedStateScript(html, mergedState) {
    let doc = String(html || '');
    const stateJson = escapeJsonForHtml(isPlainObject(mergedState) ? mergedState : {});
    const existingRe = /<script\b([^>]*\bdata-papyrus-state\b[^>]*)>[\s\S]*?<\/script>/i;
    if (existingRe.test(doc)) {
      return doc.replace(existingRe, (_, attrs) => `<script${attrs}>${stateJson}</script>`);
    }
    if (!isPlainObject(mergedState) || Object.keys(mergedState).length === 0) {
      return doc;
    }
    const tag = `<script type="application/json" data-papyrus-state>${stateJson}</script>`;
    const runtimeRe = /<script\b[^>]*\bdata-papyrus-state-runtime\b[^>]*>/i;
    const runtimeMatch = runtimeRe.exec(doc);
    if (runtimeMatch) {
      return `${doc.slice(0, runtimeMatch.index)}${tag}\n${doc.slice(runtimeMatch.index)}`;
    }
    const bodyMatch = /<body\b[^>]*>/i.exec(doc);
    const bodyStart = bodyMatch ? bodyMatch.index + bodyMatch[0].length : 0;
    const scriptRe = /<script\b([^>]*)>/gi;
    scriptRe.lastIndex = bodyStart;
    let m;
    while ((m = scriptRe.exec(doc)) !== null) {
      if (isExecutableScriptAttrs(m[1])) {
        return `${doc.slice(0, m.index)}${tag}\n${doc.slice(m.index)}`;
      }
    }
    const closeIdx = doc.toLowerCase().lastIndexOf('</body>');
    if (closeIdx >= 0) {
      return `${doc.slice(0, closeIdx)}${tag}\n${doc.slice(closeIdx)}`;
    }
    return `${doc}\n${tag}`;
  }

  function applyOpenTextEntriesToHtml(html, textMap) {
    let doc = String(html || '');
    if (!isPlainObject(textMap)) return doc;
    for (const [anchor, val] of Object.entries(textMap)) {
      if (!anchor) continue;
      const escapedAnchor = escapeRegExp(anchor);
      const blockRe = new RegExp(
        `<([a-zA-Z0-9-]+)\\b([^>]*\\bdata-papyrus-anchor\\s*=\\s*(?:"${escapedAnchor}"|'${escapedAnchor}'|${escapedAnchor})(?=[\\s>])[^>]*)>([\\s\\S]*?)<\\/\\1>`,
        'gi',
      );
      const safeText = escapeHtml(String(val ?? ''));
      doc = doc.replace(blockRe, (_, tagName, attrs) => {
        const cleanedAttrs = safeText
          ? attrs.replace(/\s*\bdata-papyrus-empty(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*))?/gi, '')
          : attrs;
        return `<${tagName}${cleanedAttrs}>${safeText}</${tagName}>`;
      });
    }
    return doc;
  }

  function flattenScalarStateEntries(obj, prefix = '', out = {}) {
    if (!isPlainObject(obj)) return out;
    for (const [key, val] of Object.entries(obj)) {
      const fullKey = prefix ? `${prefix}.${key}` : key;
      if (isPlainObject(val)) {
        flattenScalarStateEntries(val, fullKey, out);
      } else if (val !== undefined && !Array.isArray(val)) {
        out[fullKey] = val;
      }
    }
    return out;
  }

  function applyStateValuesToInputsInHtml(html, stateMap) {
    const scalars = flattenScalarStateEntries(stateMap);
    if (Object.keys(scalars).length === 0) return String(html || '');
    return String(html || '').replace(/<input\b([^>]*?)(\/?)>/gi, (full, attrs, selfClose) => {
      const typeMatch = /\btype\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attrs);
      const inputType = String(typeMatch?.[1] ?? typeMatch?.[2] ?? typeMatch?.[3] ?? 'text').toLowerCase().trim();
      if (['hidden', 'button', 'submit', 'reset', 'image', 'file'].includes(inputType)) return full;

      let matchedVal;
      let matched = false;
      const attrRe = /\b(?:data-papyrus-field|data-field|data-key|name|id)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi;
      let m;
      while ((m = attrRe.exec(attrs)) !== null) {
        const key = String(m[1] ?? m[2] ?? m[3] ?? '').trim();
        if (key && Object.prototype.hasOwnProperty.call(scalars, key)) {
          matchedVal = scalars[key];
          matched = true;
          break;
        }
      }
      if (!matched) return full;

      if (inputType === 'checkbox') {
        const nextAttrs = Boolean(matchedVal)
          ? (/\bchecked\b/i.test(attrs) ? attrs : `${attrs} checked`)
          : attrs.replace(/\s*\bchecked(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*))?/gi, '');
        return `<input${nextAttrs}${selfClose}>`;
      }
      if (inputType === 'radio') {
        const valMatch = /\bvalue\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attrs);
        const rawVal = valMatch ? String(valMatch[1] ?? valMatch[2] ?? valMatch[3] ?? '') : '';
        const shouldCheck = matchedVal != null && rawVal === String(matchedVal);
        const stripped = attrs.replace(/\s*\bchecked(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*))?/gi, '');
        const nextAttrs = shouldCheck ? `${stripped} checked` : stripped;
        return `<input${nextAttrs}${selfClose}>`;
      }
      const nextValueAttr = `value="${escapeHtml(matchedVal == null ? '' : String(matchedVal))}"`;
      const hasValueAttr = /\bvalue\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*)/i.test(attrs);
      const nextAttrs = hasValueAttr
        ? attrs.replace(/\bvalue\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]*)/i, nextValueAttr)
        : `${attrs} ${nextValueAttr}`;
      return `<input${nextAttrs}${selfClose}>`;
    });
  }

  function buildLocalCopyHtml(bundle, { state = {}, text = {}, bodyHtml = null } = {}) {
    const title = escapeHtml(bundle?.title || 'Document Copy');
    const canonical = String(bundle?.canonical_html || '');
    const embeddedState = extractEmbeddedState(canonical);
    const mergedState = { ...cloneJson(embeddedState), ...cloneJson(state || {}) };

    let doc;
    if (bundle?.edit_mode === 'full_edit' && bodyHtml) {
      doc = mergeBodyIntoCanonicalHtml(canonical, bodyHtml, { preserveStateRuntime: true });
    } else {
      doc = applyOpenTextEntriesToHtml(canonical, text);
      doc = applyStateValuesToInputsInHtml(doc, mergedState);
    }

    const bodyStart = doc.search(/<body\b[^>]*>/i);
    doc = stripShareBanner(doc, bodyStart < 0 ? 0 : bodyStart);
    doc = upsertEmbeddedStateScript(doc, mergedState);

    if (!/<html\b/i.test(doc)) {
      return [
        '<!doctype html>',
        '<html lang="en">',
        `<head><meta charset="utf-8"><title>${title}</title></head>`,
        '<body>',
        doc,
        '</body></html>',
      ].join('\n');
    }
    return doc;
  }

  function extractErrorMessage(errBody, fallback) {
    const nested = Array.isArray(errBody) ? errBody[0]?.error : errBody?.error;
    if (typeof errBody?.message === 'string' && errBody.message.trim()) return errBody.message;
    if (typeof nested?.message === 'string' && nested.message.trim()) return nested.message;
    if (typeof errBody?.detail === 'string' && errBody.detail.trim()) return errBody.detail;
    if (typeof nested === 'string' && nested.trim()) return nested;
    return fallback;
  }

  function extractErrorCode(errBody, fallback) {
    const nested = Array.isArray(errBody) ? errBody[0]?.error : errBody?.error;
    if (typeof nested === 'string' && nested.trim()) return nested;
    if (typeof nested?.code === 'string' && nested.code.trim()) return nested.code;
    if (typeof nested?.type === 'string' && nested.type.trim()) return nested.type;
    return fallback;
  }

  function createSessionController({
    dropId,
    urlSecretB64,
    storeOrigin,
    previewKey = '',
    cryptoApi,
    storage = null,
    fetchImpl = (...args) => globalThis.fetch(...args),
    wasmValidate = null,
    wasmCrypto = null,
    getWasmCrypto = null,
  }) {
    let info = null;
    let bundle = null;
    let guestToken = '';
    let docKeyBytes = null;
    let state = {};
    let text = {};
    let bodyHtml = '';
    let formFields = [];
    let aiChat = []; // Strictly local to guest browser; never returned.
    let aiConsentAccepted = false;
    let aiTurnsUsed = 0;
    let aiMaxTurns = 0;
    let returnedSummary = null;

    function buildHeaders(extra = {}) {
      const h = new Headers(extra);
      if (previewKey) h.set('X-Papyrus-Test-Key', previewKey);
      return h;
    }

    async function loadInfo() {
      const res = await fetchImpl(`${storeOrigin}/v1/drops/${encodeURIComponent(dropId)}/info`, {
        method: 'GET',
        headers: buildHeaders(),
      });
      const json = await res.json();
      if (!res.ok) {
        const err = new Error(extractErrorMessage(json, 'Could not load drop'));
        err.code = extractErrorCode(json, 'drop_error');
        err.status = res.status;
        throw err;
      }
      info = json;
      aiTurnsUsed = Number(json.ai_turns_used || 0);
      aiMaxTurns = Number(json.ai_max_turns || 0);
      return info;
    }

    async function unlock(rawCode) {
      if (!urlSecretB64) throw new Error('This link is missing its decryption fragment.');
      const urlSecretBytes = cryptoApi.fromBase64Url(urlSecretB64);
      const verifierBytes = await cryptoApi.deriveUnlockVerifier(dropId, rawCode);
      const verifierB64 = cryptoApi.toBase64Url(verifierBytes);
      const res = await fetchImpl(`${storeOrigin}/v1/drops/${encodeURIComponent(dropId)}/unlock`, {
        method: 'POST',
        headers: buildHeaders({ 'Content-Type': 'application/json' }),
        body: JSON.stringify({ unlock_verifier: verifierB64 }),
      });
      const body = await res.json();
      if (!res.ok) {
        const err = new Error(extractErrorMessage(body, 'Unlock failed'));
        err.code = extractErrorCode(body, 'unlock_failed');
        err.status = res.status;
        err.attemptsRemaining = body?.attempts_remaining;
        throw err;
      }
      docKeyBytes = await cryptoApi.deriveOutboundKey(dropId, urlSecretBytes, rawCode);
      const sealedBytes = cryptoApi.fromBase64Url(body.outbound_b64);
      bundle = await cryptoApi.openOutboundBundle(dropId, docKeyBytes, sealedBytes);
      guestToken = body.guest_token;
      aiTurnsUsed = Number(body.ai?.turns_used || 0);
      aiMaxTurns = Number(body.ai?.max_turns || bundle.ai_disclosure?.max_turns || 0);

      const restored = await cryptoApi.loadEncryptedDraft(storage, dropId, docKeyBytes);
      if (restored && typeof restored === 'object') {
        const filtered = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, restored.state || {}, restored.text || {});
        state = filtered.acceptedState;
        text = filtered.acceptedText;
        if (bundle.edit_mode === 'full_edit' && typeof restored.body_html === 'string') {
          bodyHtml = restored.body_html;
        }
      } else {
        state = {};
        text = {};
        bodyHtml = bundle.edit_mode === 'full_edit' ? bundle.canonical_html : '';
      }
      if (typeof cryptoApi.saveTabSessionParams === 'function') {
        cryptoApi.saveTabSessionParams(storage, dropId, {
          v: 1,
          urlSecret: urlSecretB64,
          previewKey,
          docKeyB64: cryptoApi.toBase64Url(docKeyBytes),
          guestToken,
        });
      }
      await persistSession();
      return { bundle, state: cloneJson(state), text: cloneJson(text), bodyHtml };
    }

    async function persistDraft() {
      if (!storage || !docKeyBytes || !bundle || returnedSummary) return;
      await cryptoApi.saveEncryptedDraft(storage, dropId, docKeyBytes, {
        state,
        text,
        body_html: bundle.edit_mode === 'full_edit' ? bodyHtml : null,
        updated_at: new Date().toISOString(),
      });
    }

    async function persistSession() {
      if (!storage || !docKeyBytes || !bundle || returnedSummary) return;
      if (typeof cryptoApi.saveEncryptedSession !== 'function') return;
      await cryptoApi.saveEncryptedSession(storage, dropId, docKeyBytes, {
        bundle,
        aiConsentAccepted,
        aiChat,
        updated_at: new Date().toISOString(),
      });
    }

    function clearTabState() {
      cryptoApi.clearEncryptedDraft?.(storage, dropId);
      cryptoApi.clearEncryptedSession?.(storage, dropId);
      cryptoApi.clearTabSessionParams?.(storage, dropId);
    }

    async function resumeTabSession() {
      if (!storage || !dropId) return null;
      const tab = cryptoApi.loadTabSessionParams?.(storage, dropId);
      if (!tab?.docKeyB64 || !tab?.guestToken || typeof cryptoApi.loadEncryptedSession !== 'function') return null;
      try {
        const restoredKey = cryptoApi.fromBase64Url(tab.docKeyB64);
        const session = await cryptoApi.loadEncryptedSession(storage, dropId, restoredKey);
        if (!session?.bundle) return null;
        docKeyBytes = restoredKey;
        bundle = session.bundle;
        guestToken = tab.guestToken;
        aiConsentAccepted = Boolean(session.aiConsentAccepted);
        aiChat = Array.isArray(session.aiChat) ? session.aiChat.slice() : [];
        if (info) {
          aiTurnsUsed = Number(info.ai_turns_used || 0);
          aiMaxTurns = Number(info.ai_max_turns || bundle.ai_disclosure?.max_turns || 0);
        }
        const restored = await cryptoApi.loadEncryptedDraft(storage, dropId, docKeyBytes);
        if (restored && typeof restored === 'object') {
          const filtered = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, restored.state || {}, restored.text || {});
          state = filtered.acceptedState;
          text = filtered.acceptedText;
          bodyHtml = bundle.edit_mode === 'full_edit'
            ? (typeof restored.body_html === 'string' && restored.body_html ? restored.body_html : bundle.canonical_html)
            : '';
        } else {
          state = {};
          text = {};
          bodyHtml = bundle.edit_mode === 'full_edit' ? bundle.canonical_html : '';
        }
        return {
          bundle,
          state: cloneJson(state),
          text: cloneJson(text),
          bodyHtml,
          aiChat: aiChat.slice(),
          aiConsentAccepted,
        };
      } catch {
        return null;
      }
    }

    async function updateState(nextState) {
      if (!bundle) throw new Error('Drop is locked');
      const filtered = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, nextState, {});
      state = filtered.acceptedState;
      await persistDraft();
      return { state: cloneJson(state), rejectedSlices: filtered.rejectedSlices };
    }

    async function updateText(anchor, value) {
      if (!bundle) throw new Error('Drop is locked');
      if (bundle.edit_mode === 'fill_open_parts' && !anchorAllowed(bundle.open_policy, anchor)) {
        return { accepted: false, reason: 'locked by the author', text: cloneJson(text) };
      }
      if (value == null) delete text[anchor];
      else text[anchor] = String(value);
      await persistDraft();
      return { accepted: true, text: cloneJson(text) };
    }

    async function updateBodyHtml(nextHtml) {
      if (!bundle || bundle.edit_mode !== 'full_edit') {
        throw new Error('Full body editing is only permitted in full_edit mode');
      }
      bodyHtml = String(nextHtml || '');
      await persistDraft();
    }

    async function updateLiveSnapshot(snapshot = {}) {
      if (!bundle || returnedSummary) return getStateSnapshot();
      let changed = false;
      if (snapshot.state && typeof snapshot.state === 'object') {
        const filtered = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, snapshot.state, {});
        state = { ...state, ...filtered.acceptedState };
        changed = true;
      }
      if (snapshot.text && typeof snapshot.text === 'object') {
        const filtered = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, {}, snapshot.text);
        text = { ...text, ...filtered.acceptedText };
        changed = true;
      }
      if (bundle.edit_mode === 'full_edit' && typeof snapshot.body_html === 'string') {
        bodyHtml = snapshot.body_html;
        changed = true;
      } else if (bundle.edit_mode === 'full_edit' && typeof snapshot.bodyHtml === 'string') {
        bodyHtml = snapshot.bodyHtml;
        changed = true;
      }
      if (Array.isArray(snapshot.form_fields)) {
        formFields = snapshot.form_fields.slice();
      } else if (Array.isArray(snapshot.formFields)) {
        formFields = snapshot.formFields.slice();
      }
      if (changed) await persistDraft();
      return getStateSnapshot();
    }

    function getStateSnapshot() {
      return {
        info,
        bundle,
        state: cloneJson(state),
        text: cloneJson(text),
        bodyHtml,
        formFields: formFields.slice(),
        aiChat: aiChat.slice(),
        aiConsentAccepted,
        aiTurnsUsed,
        aiMaxTurns,
        returnedSummary,
      };
    }

    function acceptAiDisclosure() {
      aiConsentAccepted = true;
      void persistSession();
    }

    async function sendAiMessage(userText) {
      if (!bundle || !guestToken) throw new Error('Drop is locked');
      if (!bundle.ai_disclosure?.enabled) throw new Error('AI assistance is disabled for this drop.');
      if (!aiConsentAccepted) throw new Error('Please review and accept the AI disclosure first.');
      if (aiTurnsUsed >= aiMaxTurns) {
        const err = new Error('The AI turn allowance for this drop has been reached.');
        err.code = 'ai_allowance_exhausted';
        err.status = 429;
        throw err;
      }
      const prompt = String(userText || '').trim();
      if (!prompt) throw new Error('Enter a message for the AI assistant.');

      const messages = [
        ...aiChat.map((m) => ({ role: m.role, content: m.content })),
        { role: 'user', content: prompt },
      ];
      const res = await fetchImpl(`${storeOrigin}/v1/drops/${encodeURIComponent(dropId)}/ai`, {
        method: 'POST',
        headers: buildHeaders({
          Authorization: `Bearer ${guestToken}`,
          'Content-Type': 'application/json',
        }),
        body: JSON.stringify({
          system: buildGuestSystemPrompt(bundle, state, text, bodyHtml, formFields),
          messages,
        }),
      });
      if (!res.ok) {
        const errBody = await res.json().catch(() => ({}));
        const usedHeaderOnErr = res.headers?.get?.('x-papyrus-ai-turns-used');
        if (usedHeaderOnErr && /^\d+$/.test(usedHeaderOnErr)) {
          aiTurnsUsed = Number(usedHeaderOnErr);
        }
        const err = new Error(extractErrorMessage(errBody, 'AI request failed'));
        err.code = extractErrorCode(errBody, 'ai_error');
        err.status = res.status;
        throw err;
      }
      const usedHeader = res.headers?.get?.('x-papyrus-ai-turns-used');
      aiTurnsUsed = usedHeader && /^\d+$/.test(usedHeader) ? Number(usedHeader) : aiTurnsUsed + 1;
      const rawReply = await readAiReplyText(res, bundle.ai_disclosure.provider);

      let visibleText = rawReply;
      let rejected = [];
      let dirty = false;
      const parsedEntries = parseAiEntries(rawReply);
      visibleText = parsedEntries.visibleText;
      if (parsedEntries.entries) {
        const filtered = filterEntriesByPolicy(
          bundle.edit_mode,
          bundle.open_policy,
          parsedEntries.entries.state || {},
          parsedEntries.entries.text || {},
        );
        state = { ...state, ...filtered.acceptedState };
        text = { ...text, ...filtered.acceptedText };
        rejected = [...filtered.rejectedSlices, ...filtered.rejectedAnchors];
        dirty = true;
      }
      let documentUpdated = false;
      if (bundle.edit_mode === 'full_edit') {
        const parsedDoc = parseAiDocument(visibleText);
        visibleText = parsedDoc.visibleText;
        if (parsedDoc.documentHtml) {
          bodyHtml = parsedDoc.documentHtml;
          documentUpdated = true;
          dirty = true;
        }
      }
      if (dirty) await persistDraft();

      aiChat.push({ role: 'user', content: prompt });
      aiChat.push({ role: 'assistant', content: visibleText || rawReply });
      await persistSession();
      return {
        reply: visibleText || rawReply,
        turnsUsed: aiTurnsUsed,
        maxTurns: aiMaxTurns,
        state: cloneJson(state),
        text: cloneJson(text),
        bodyHtml,
        documentUpdated,
        rejected,
      };
    }

    async function buildAndValidateReturnPayload(note = null) {
      if (!bundle) throw new Error('Drop is locked');
      const cleanNote = typeof note === 'string' && note.trim() ? note.trim() : null;
      const payload = {
        schema: 1,
        drop_id: dropId,
        edit_mode: bundle.edit_mode,
        state: cloneJson(state),
        deleted: [],
        text: cloneJson(text),
        body_html: bundle.edit_mode === 'full_edit' ? (bodyHtml || bundle.canonical_html) : null,
        note: cleanNote,
        returned_at: new Date().toISOString(),
      };
      // Client-side guard matching crates/papyrus-core: never leak AI chat.
      if (Object.prototype.hasOwnProperty.call(payload, 'ai_chat')) {
        throw new Error('AI chat must never be included');
      }
      const localCheck = filterEntriesByPolicy(bundle.edit_mode, bundle.open_policy, payload.state, payload.text);
      if (localCheck.rejectedSlices.length || localCheck.rejectedAnchors.length) {
        throw new Error('Entered values include a locked field or section');
      }
      if (typeof wasmValidate === 'function') {
        const validation = await wasmValidate({
          expected_mode: bundle.edit_mode,
          open_policy: bundle.open_policy,
          payload,
        });
        if (!validation?.valid) {
          throw new Error(validation?.message || 'Return payload failed validation');
        }
      }
      return payload;
    }

    async function submitReturn(note = null) {
      if (!bundle || !guestToken) throw new Error('Drop is locked');
      const payload = await buildAndValidateReturnPayload(note);
      const envelope = await cryptoApi.sealReturnPayload(dropId, bundle.sender_return_pub_b64url, payload, {
        wasmCrypto,
        getWasmCrypto,
      });
      const res = await fetchImpl(`${storeOrigin}/v1/drops/${encodeURIComponent(dropId)}/return`, {
        method: 'POST',
        headers: buildHeaders({
          Authorization: `Bearer ${guestToken}`,
          'Content-Type': 'application/json',
        }),
        body: JSON.stringify(envelope),
      });
      const resBody = await res.json().catch(() => ({}));
      if (!res.ok) {
        const err = new Error(extractErrorMessage(resBody, 'Could not submit return'));
        err.code = extractErrorCode(resBody, 'return_failed');
        err.status = res.status;
        throw err;
      }

      const localCopyHtml = buildLocalCopyHtml(bundle, {
        state: payload.state,
        text: payload.text,
        bodyHtml: payload.body_html,
        note: payload.note,
        returnedAt: payload.returned_at,
      });

      // Wipe guest secrets, AI chat, and all sessionStorage tab keys immediately.
      clearTabState();
      aiChat = [];
      guestToken = '';
      docKeyBytes = null;
      returnedSummary = {
        returned_ms: resBody.returned_ms,
        localCopyHtml,
        filename: `${String(bundle.title || 'document').replace(/[^a-z0-9._-]+/gi, '-')}-returned.html`,
      };
      return returnedSummary;
    }

    return {
      loadInfo,
      unlock,
      resumeTabSession,
      clearTabState,
      updateState,
      updateText,
      updateBodyHtml,
      updateLiveSnapshot,
      acceptAiDisclosure,
      sendAiMessage,
      buildAndValidateReturnPayload,
      submitReturn,
      getState: getStateSnapshot,
    };
  }

  async function mount({
    doc = globalThis.document,
    win = globalThis.window,
    cryptoApi = globalThis.PapyrusDropCrypto,
    Signal = globalThis.PapyrusSignal,
    getConfig = async () => fetch('/web-config.json', { cache: 'no-store' }).then((r) => (r.ok ? r.json() : {})).catch(() => ({})),
  } = {}) {
    if (!doc || !doc.body || !cryptoApi || !Signal) return null;
    const appRoot = doc.getElementById('drop-guest-root');
    if (!appRoot) return null;

    const i18n = createGuestI18n(win, doc);
    const t = i18n.t;
    const enhanceSelect = win?.PapyrusSelect?.enhanceSelect || null;

    const cfg = await getConfig();
    const storeOrigin = String(cfg?.storeOrigin || 'https://store.papyrusapp.net').replace(/\/+$/, '');
    const allowPreviewKey = cfg?.environment === 'preview' || cfg?.environment === 'local-dev';
    const storage = (() => {
      try { return win.sessionStorage || null; } catch (_) { return null; }
    })();

    const { dropId, urlSecret, previewKey } = cryptoApi.parseUrlDropParams(win.location);
    const savedTab = dropId && typeof cryptoApi.loadTabSessionParams === 'function'
      ? cryptoApi.loadTabSessionParams(storage, dropId)
      : null;
    const effectiveUrlSecret = urlSecret || savedTab?.urlSecret || '';
    const effectivePreviewKey = allowPreviewKey ? (previewKey || savedTab?.previewKey || '') : '';
    if (dropId && (urlSecret || (allowPreviewKey && previewKey)) && typeof cryptoApi.saveTabSessionParams === 'function') {
      const nextParams = {
        ...(savedTab || {}),
        v: 1,
        urlSecret: effectiveUrlSecret,
      };
      if (allowPreviewKey) {
        nextParams.previewKey = effectivePreviewKey;
      } else {
        delete nextParams.previewKey;
      }
      cryptoApi.saveTabSessionParams(storage, dropId, nextParams);
    } else if (!allowPreviewKey && savedTab?.previewKey && dropId && typeof cryptoApi.saveTabSessionParams === 'function') {
      const cleanedParams = { ...(savedTab || {}), v: 1 };
      delete cleanedParams.previewKey;
      cryptoApi.saveTabSessionParams(storage, dropId, cleanedParams);
    }
    if (urlSecret || previewKey) {
      try {
        win.history?.replaceState?.(null, '', `${win.location.pathname || '/'}${win.location.search || ''}`);
      } catch (_) {}
    }

    const wasmIntegrity =
      doc.querySelector('meta[name="papyrus-wasm-integrity"]')?.getAttribute('content')?.trim() || '';
    const controller = createSessionController({
      dropId,
      urlSecretB64: effectiveUrlSecret,
      storeOrigin,
      previewKey: effectivePreviewKey,
      cryptoApi,
      storage,
      getWasmCrypto: typeof cryptoApi.loadBrowserDropWasmCrypto === 'function'
        ? () => cryptoApi.loadBrowserDropWasmCrypto({
          wasmUrl: '/papyrus_web_wasm.wasm',
          wasmIntegrity,
          defaultFetch: true,
        })
        : null,
    });

    let uiPhase = 'loading'; // loading | unlock | workspace | returned | error
    let statusMessage = '';
    let aiErrorMessage = '';
    let isBusy = false;
    let busyLabel = '';
    let pendingUserPrompt = '';
    let returnModalOpen = false;
    let privacyOpen = false;
    let unlockCodeInput = '';
    let aiInput = '';
    let noteInput = '';
    let frameEl = null;
    let frameReady = false;

    const headerMount = doc.createElement('div');
    const privacyMount = doc.createElement('section');
    privacyMount.className = 'drop-guest-privacy-bar';
    const mainMount = doc.createElement('main');
    mainMount.className = 'drop-guest-main';
    const toolbarMount = doc.createElement('footer');
    toolbarMount.className = 'footerbar drop-guest-toolbar';
    toolbarMount.setAttribute('data-drop-bottom-toolbar', 'true');
    toolbarMount.hidden = true;
    appRoot.replaceChildren(headerMount, privacyMount, mainMount, toolbarMount);

    let workspaceEls = null; // Retained across workspace updates so iframe & composer never reset.
    let activeDialog = null;
    const pendingSnapshots = new Map();
    let snapshotSeq = 0;

    function requestFrameSnapshot(timeoutMs = 400) {
      if (!frameEl || !frameReady || !frameEl.contentWindow) return Promise.resolve(null);
      const requestId = `snap_${++snapshotSeq}`;
      return new Promise((resolve) => {
        const timer = setTimeout(() => {
          pendingSnapshots.delete(requestId);
          resolve(null);
        }, timeoutMs);
        pendingSnapshots.set(requestId, (snapshot) => {
          clearTimeout(timer);
          resolve(snapshot);
        });
        frameEl.contentWindow.postMessage({
          type: 'papyrus-drop-request-snapshot',
          requestId,
        }, '*');
      });
    }

    function buildFrameHtmlForSnap(snap) {
      const sourceHtml = snap.bundle.edit_mode === 'full_edit'
        ? mergeBodyIntoCanonicalHtml(snap.bundle.canonical_html, snap.bodyHtml)
        : snap.bundle.canonical_html;
      return buildDropFrameSrcdoc({
        html: sourceHtml,
        appOrigin: win?.location?.origin || '',
        editMode: snap.bundle.edit_mode,
        openPolicy: snap.bundle.open_policy,
        state: snap.state,
        text: snap.text,
        placeholder: t('dropGuest.responsePlaceholder'),
      });
    }

    function syncFrameEntries(forceReloadSrcdoc = false) {
      const snap = controller.getState();
      if (!frameEl || !snap.bundle) return;
      if (forceReloadSrcdoc && snap.bundle.edit_mode === 'full_edit') {
        frameReady = false;
        frameEl.srcdoc = buildFrameHtmlForSnap(snap);
        return;
      }
      if (!frameReady) return;
      frameEl.contentWindow?.postMessage({
        type: 'papyrus-drop-sync-entries',
        state: snap.state,
        text: snap.text,
        bodyHtml: snap.bodyHtml,
      }, '*');
    }

    win.addEventListener('message', async (event) => {
      if (!frameEl || event.source !== frameEl.contentWindow || !event.data || typeof event.data !== 'object') return;
      if (event.data.type === 'papyrus-drop-frame-ready') {
        frameReady = true;
      } else if (event.data.type === 'papyrus-drop-snapshot') {
        await controller.updateLiveSnapshot({
          state: event.data.state,
          text: event.data.text,
          body_html: event.data.body_html,
          form_fields: event.data.form_fields,
        });
        const reqId = event.data.requestId;
        if (reqId && pendingSnapshots.has(reqId)) {
          const resolve = pendingSnapshots.get(reqId);
          pendingSnapshots.delete(reqId);
          resolve(event.data);
        }
      } else if (event.data.type === 'papyrus-drop-state') {
        await controller.updateLiveSnapshot({
          state: event.data.state || {},
          body_html: event.data.body_html,
          form_fields: event.data.form_fields,
        });
      } else if (event.data.type === 'papyrus-recipient-text') {
        await controller.updateText(event.data.anchor, event.data.text);
      } else if (event.data.type === 'papyrus-drop-body') {
        await controller.updateBodyHtml(event.data.body_html || '');
      }
    });

    function buildHeader(snap) {
      doc.title = snap.bundle?.title ? `${snap.bundle.title} — ${t('dropGuest.pageTitle')}` : t('dropGuest.pageTitle');
      const logoImg = doc.createElement('img');
      logoImg.className = 'brand-mark';
      logoImg.src = '/papyrus-logo.svg';
      logoImg.width = 30;
      logoImg.height = 30;
      logoImg.alt = '';
      const brandLink = Signal.node('a', {
        document: doc,
        className: 'drop-guest-brand',
        attributes: {
          href: DOWNLOAD_PAPYRUS_URL,
          target: '_blank',
          rel: 'noopener noreferrer',
          'aria-label': t('dropGuest.downloadPapyrusAria'),
        },
        content: [
          logoImg,
          Signal.node('span', {
            document: doc,
            className: 'wordmark',
            content: ['Papyrus', Signal.node('span', { document: doc, className: 'dot', text: '.' })],
          }),
        ],
      });

      const identityNodes = [brandLink];
      if (uiPhase === 'workspace' && snap.bundle) {
        const sender = senderDisplayName(snap.bundle);
        const modeText = snap.bundle.edit_mode === 'full_edit'
          ? t('dropGuest.modeFullEdit')
          : t('dropGuest.modeFillOpen');
        identityNodes.push(
          Signal.node('h1', {
            document: doc,
            className: 'drop-guest-header__title',
            text: snap.bundle.title || t('dropGuest.pageTitle'),
          }),
          Signal.node('span', {
            document: doc,
            className: 'drop-guest-header__sender',
            attributes: { 'data-drop-sender-name': 'true' },
            text: t('dropGuest.fromSender', { sender }),
          }),
          Signal.badge({ document: doc, text: modeText, variant: 'info' }),
        );
      }

      const downloadBtn = Signal.node('a', {
        document: doc,
        className: ['btn', 'btn--primary', 'drop-guest-download-link'],
        attributes: {
          href: DOWNLOAD_PAPYRUS_URL,
          target: '_blank',
          rel: 'noopener noreferrer',
          'data-drop-download-papyrus': 'true',
          'aria-label': t('dropGuest.downloadPapyrusAria'),
        },
        content: [
          Signal.materialIcon({ document: doc, symbol: 'download', size: 18, className: 'btn__icon' }),
          t('dropGuest.downloadPapyrus'),
        ],
      });

      const langSelect = doc.createElement('select');
      langSelect.id = 'drop-guest-language';
      langSelect.className = 'lang-select';
      langSelect.setAttribute('aria-label', t('dropGuest.languageLabel'));
      langSelect.title = t('dropGuest.languageLabel');
      const currentLocale = i18n.getLocale();
      for (const entry of i18n.registry()) {
        const opt = doc.createElement('option');
        opt.value = entry.tag;
        opt.textContent = entry.name;
        opt.dataset.flag = entry.tag;
        opt.selected = entry.tag === currentLocale;
        langSelect.appendChild(opt);
      }
      langSelect.value = currentLocale;
      langSelect.addEventListener('change', () => {
        i18n.setLocale(langSelect.value);
        renderAll();
      });

      const header = Signal.node('header', {
        document: doc,
        className: ['headerbar', 'headerbar--rail', 'drop-guest-header'],
        content: [
          ...identityNodes,
          Signal.node('div', {
            document: doc,
            className: 'headerbar__actions',
            content: [downloadBtn, langSelect],
          }),
        ],
      });
      headerMount.replaceChildren(header);
      if (typeof enhanceSelect === 'function') {
        enhanceSelect(langSelect, { document: doc, Signal, underline: true, align: 'right' });
      }
    }

    function buildPrivacyDisclosure(snap) {
      const aiEnabled = snap.bundle
        ? Boolean(snap.bundle.ai_disclosure?.enabled)
        : Boolean(snap.info?.ai_enabled);
      const sender = snap.bundle ? senderDisplayName(snap.bundle) : 'Sender';
      const provider = snap.bundle?.ai_disclosure?.provider || snap.info?.ai_provider || '';
      const model = snap.bundle?.ai_disclosure?.model || snap.info?.ai_model || '';

      const item = (titleKey, bodyText) => Signal.node('div', {
        document: doc,
        className: 'drop-guest-privacy-item',
        content: [
          Signal.node('strong', { document: doc, text: t(titleKey) }),
          Signal.node('p', { document: doc, text: bodyText }),
        ],
      });

      const aiDetailText = aiEnabled && provider && model
        ? t('dropGuest.privacyAiEnabledBody', { sender, provider, model })
        : aiEnabled
          ? t('dropGuest.privacyAiEnabledBody', { sender, provider: provider || 'AI', model: model || 'hosted' })
          : t('dropGuest.privacyAiDisabledBody');

      const details = Signal.disclosure({
        document: doc,
        open: privacyOpen,
        summary: t('dropGuest.privacySummary'),
        summaryTrailing: Signal.materialIcon({ document: doc, symbol: 'lock', size: 16 }),
        attributes: { 'data-drop-privacy-disclosure': 'true' },
        content: [
          Signal.node('div', {
            document: doc,
            className: 'drop-guest-privacy-grid',
            content: [
              item('dropGuest.privacyLocalTitle', t('dropGuest.privacyLocalBody')),
              item('dropGuest.privacyTransferTitle', t('dropGuest.privacyTransferBody')),
              item('dropGuest.privacyAiTitle', aiDetailText),
            ],
          }),
        ],
      });
      details.addEventListener('toggle', () => {
        privacyOpen = details.open;
      });
      privacyMount.replaceChildren(details);
    }

    function buildToolbar(snap) {
      if (uiPhase !== 'workspace' || !snap.bundle) {
        toolbarMount.hidden = true;
        toolbarMount.replaceChildren();
        return;
      }
      const sender = senderDisplayName(snap.bundle);
      toolbarMount.hidden = false;
      const statusSpan = Signal.node('span', {
        document: doc,
        className: 'footerbar__status',
        content: [
          Signal.node('span', { document: doc, className: 'live-dot', attributes: { 'aria-hidden': 'true' } }),
          t('dropGuest.toolbarStatus'),
        ],
      });
      const returnBtn = Signal.button({
        document: doc,
        variant: 'primary',
        leadingSymbol: 'keyboard_return',
        text: t('dropGuest.returnButton', { sender }),
        disabled: isBusy,
        attributes: { 'data-drop-open-return': 'true' },
        onClick: () => {
          returnModalOpen = true;
          statusMessage = '';
          renderReturnModal(controller.getState());
        },
      });
      toolbarMount.replaceChildren(statusSpan, returnBtn);
    }

    async function submitAiTurn() {
      if (!workspaceEls?.aiComposer || isBusy) return;
      const snap = controller.getState();
      if (!snap.bundle?.ai_disclosure?.enabled || !snap.aiConsentAccepted) return;
      if (snap.aiTurnsUsed >= snap.aiMaxTurns) return;
      const prompt = String(aiInput || '').trim();
      if (!prompt) return;

      isBusy = true;
      busyLabel = t('dropGuest.aiWorking');
      pendingUserPrompt = prompt;
      aiInput = '';
      aiErrorMessage = '';
      updateWorkspaceAi(controller.getState());
      try {
        await requestFrameSnapshot();
        const result = await controller.sendAiMessage(prompt);
        pendingUserPrompt = '';
        isBusy = false;
        busyLabel = '';
        updateWorkspaceAi(controller.getState());
        syncFrameEntries(Boolean(result?.documentUpdated));
      } catch (err) {
        pendingUserPrompt = '';
        aiInput = prompt;
        isBusy = false;
        busyLabel = '';
        aiErrorMessage = err.message || 'AI request failed';
        updateWorkspaceAi(controller.getState());
      }
    }

    function updateWorkspaceAi(snap) {
      if (!workspaceEls || !workspaceEls.hasAi) return;
      const { aiPane, aiLog, aiTurnBar, aiComposer, chatFollow } = workspaceEls;
      Signal.chatPane.configure(aiPane, {
        labels: { heading: t('dropGuest.aiHeading') },
        editing: { visible: false },
        comments: { visible: false },
        readerView: { visible: false },
      });

      const remaining = Math.max(0, snap.aiMaxTurns - snap.aiTurnsUsed);
      const exhausted = snap.aiTurnsUsed >= snap.aiMaxTurns;
      aiTurnBar.textContent = exhausted
        ? t('dropGuest.aiAllowanceUsed')
        : t('dropGuest.aiTurnsRemaining', { remaining, max: snap.aiMaxTurns });

      aiLog.replaceChildren();
      if (!snap.aiConsentAccepted) {
        const sender = senderDisplayName(snap.bundle);
        aiLog.append(Signal.banner({
          document: doc,
          info: true,
          title: t('dropGuest.aiConsentTitle', { sender }),
          detail: t('dropGuest.aiConsentDetail', {
            sender,
            provider: snap.bundle.ai_disclosure.provider || '',
            model: snap.bundle.ai_disclosure.model || '',
            max: snap.aiMaxTurns,
          }),
          trailing: Signal.button({
            document: doc,
            variant: 'primary',
            text: t('dropGuest.aiConsentButton'),
            attributes: { 'data-drop-ai-consent': 'true' },
            onClick: () => {
              controller.acceptAiDisclosure();
              updateWorkspaceAi(controller.getState());
              aiComposer.focus();
            },
          }),
        }));
      } else {
        for (const msg of snap.aiChat) {
          aiLog.append(renderMessageBubble(doc, msg, win?.PapyrusMarkdown));
        }
        if (pendingUserPrompt) {
          aiLog.append(renderMessageBubble(doc, { role: 'user', content: pendingUserPrompt }, win?.PapyrusMarkdown));
          aiLog.append(Signal.node('div', {
            document: doc,
            className: ['msg', 'assistant', 'pending'],
            text: busyLabel || t('dropGuest.aiWorking'),
          }));
        }
        if (aiErrorMessage) {
          aiLog.append(Signal.card({
            document: doc,
            surface: 'error',
            supporting: aiErrorMessage,
            attributes: { role: 'alert', 'data-drop-ai-error': 'true' },
          }));
        }
      }

      const inputEl = aiComposer.element.querySelector('#chatinput');
      const sendBtn = aiComposer.element.querySelector('#chatsend');
      const placeholder = exhausted
        ? t('dropGuest.aiExhaustedPlaceholder')
        : t('dropGuest.aiComposerPlaceholder');
      if (inputEl) {
        inputEl.setAttribute('placeholder', placeholder);
        inputEl.setAttribute('aria-label', placeholder);
      }
      if (sendBtn) {
        const sendLabel = isBusy ? t('dropGuest.aiWorking') : (exhausted ? t('dropGuest.aiAllowanceUsed') : t('dropGuest.aiSend'));
        sendBtn.setAttribute('aria-label', sendLabel);
        sendBtn.title = sendLabel;
      }

      const blocked = !snap.aiConsentAccepted || exhausted;
      aiComposer.update({
        capabilities: { context: false, fileDrop: false },
        draft: aiInput,
        disabled: isBusy || blocked,
        busy: isBusy,
        submissionBlocked: isBusy || blocked,
        activity: isBusy
          ? { active: true, label: busyLabel || t('dropGuest.aiWorking') }
          : { active: false, label: '' },
        modelPreparation: { visible: false, status: '', actionVisible: false, actionDisabled: false },
        dictation: { available: false, preparing: false, opening: false, recording: false },
        ambient: { available: false, disabled: false, reason: '' },
        sources: [],
      });
      if (chatFollow) chatFollow.stick();
      else aiLog.scrollTop = aiLog.scrollHeight;
    }

    function wireChatResize(rootEl, resizeHandle, iframe) {
      const ChatResize = win?.PapyrusChatResize;
      if (!ChatResize || !rootEl || !resizeHandle) return;
      const localStore = (() => {
        try { return win.localStorage || null; } catch (_) { return null; }
      })();
      const desktopLayout = typeof win.matchMedia === 'function'
        ? win.matchMedia('(min-width: 961px)')
        : { matches: true };
      let preferredWidth = ChatResize.parsePreference(
        (() => { try { return localStore?.getItem?.('papyrus-chat-pane-width'); } catch (_) { return null; } })(),
        340,
      );
      let resizingPointer = null;

      function bounds() {
        return ChatResize.bounds(rootEl.clientWidth || win.innerWidth || 1024, 280, 480, 12);
      }

      function applyWidth() {
        const range = bounds();
        const effective = ChatResize.clamp(preferredWidth, range.minimum, range.maximum);
        rootEl.style.setProperty('--chat-pane-width', `${effective}px`);
        resizeHandle.setAttribute('aria-valuemin', String(range.minimum));
        resizeHandle.setAttribute('aria-valuemax', String(range.maximum));
        resizeHandle.setAttribute('aria-valuenow', String(Math.round(effective)));
        resizeHandle.tabIndex = desktopLayout.matches ? 0 : -1;
        return effective;
      }

      function persistWidth() {
        try { localStore?.setItem?.('papyrus-chat-pane-width', String(Math.round(preferredWidth))); } catch (_) {}
      }

      resizeHandle.addEventListener('pointerdown', (event) => {
        if (!desktopLayout.matches) return;
        resizingPointer = event.pointerId;
        resizeHandle.setPointerCapture?.(event.pointerId);
        resizeHandle.classList.add('active');
        if (iframe) iframe.style.pointerEvents = 'none';
        event.preventDefault();
      });

      resizeHandle.addEventListener('pointermove', (event) => {
        if (resizingPointer !== event.pointerId) return;
        const right = rootEl.getBoundingClientRect().right;
        const range = bounds();
        preferredWidth = ChatResize.clamp(right - event.clientX, range.minimum, range.maximum);
        applyWidth();
      });

      function finishResize(event) {
        if (resizingPointer === null || (event?.pointerId != null && event.pointerId !== resizingPointer)) return;
        if (resizeHandle.hasPointerCapture?.(resizingPointer)) {
          resizeHandle.releasePointerCapture(resizingPointer);
        }
        resizingPointer = null;
        resizeHandle.classList.remove('active');
        if (iframe) iframe.style.pointerEvents = '';
        persistWidth();
      }

      resizeHandle.addEventListener('pointerup', finishResize);
      resizeHandle.addEventListener('pointercancel', finishResize);
      resizeHandle.addEventListener('lostpointercapture', finishResize);
      resizeHandle.addEventListener('keydown', (event) => {
        const next = ChatResize.keyboardWidth(event.key, applyWidth(), bounds(), event.shiftKey);
        if (next === null) return;
        event.preventDefault();
        preferredWidth = next;
        applyWidth();
        persistWidth();
      });
      win.addEventListener('resize', applyWidth);
      if (typeof desktopLayout.addEventListener === 'function') {
        desktopLayout.addEventListener('change', applyWidth);
      }
      applyWidth();
    }

    function ensureWorkspaceMounted(snap) {
      if (workspaceEls && workspaceEls.dropId === snap.bundle.drop_id) {
        if (workspaceEls.hasAi) updateWorkspaceAi(snap);
        return;
      }

      workspaceEls = null;
      frameReady = false;

      const rootEl = Signal.node('div', { document: doc, className: 'drop-guest-workspace' });
      const iframe = doc.createElement('iframe');
      iframe.id = 'drop-document-frame';
      iframe.className = 'document-viewport__canvas';
      iframe.setAttribute('sandbox', 'allow-scripts allow-downloads allow-pointer-lock');
      iframe.title = snap.bundle.title || t('dropGuest.pageTitle');
      iframe.srcdoc = buildFrameHtmlForSnap(snap);
      frameEl = iframe;

      const docWorkspace = Signal.node('div', {
        document: doc,
        className: ['document-workspace', 'app-sheet'],
        content: [
          Signal.node('section', {
            document: doc,
            className: 'document-viewport',
            content: [
              Signal.node('div', {
                document: doc,
                className: 'document-viewport__stage',
                content: [iframe],
              }),
            ],
          }),
        ],
      });
      rootEl.append(docWorkspace);

      const hasAi = Boolean(snap.bundle.ai_disclosure?.enabled);
      if (hasAi) {
        const aiLog = doc.createElement('div');
        const aiComposer = Signal.composer({
          document: doc,
          labels: {
            inputPlaceholder: t('dropGuest.aiComposerPlaceholder'),
            send: t('dropGuest.aiSend'),
            preparing: t('dropGuest.aiWorking'),
          },
          data: {
            capabilities: { context: false, fileDrop: false },
            draft: '',
            disabled: true,
            busy: false,
            submissionBlocked: true,
            activity: { active: false, label: '' },
            modelPreparation: { visible: false, status: '', actionVisible: false, actionDisabled: false },
            dictation: { available: false, preparing: false, opening: false, recording: false },
            ambient: { available: false, disabled: false, reason: '' },
            sources: [],
          },
          callbacks: {
            onDraftChange: (value) => { aiInput = value; },
            onSubmit: () => { void submitAiTurn(); },
          },
        });
        const chatInputEl = aiComposer.element.querySelector('#chatinput');
        if (chatInputEl) {
          chatInputEl.setAttribute('data-drop-ai-input', 'true');
          chatInputEl.addEventListener('paste', (event) => {
            const html = event.clipboardData && event.clipboardData.getData('text/html');
            const plain = event.clipboardData && event.clipboardData.getData('text/plain');
            if (!html && !plain) return;
            const sanitizer = win?.PapyrusMarkdown?.sanitizeComposerHtml;
            if (html && typeof sanitizer === 'function') {
              const sanitized = sanitizer(doc, html);
              if (sanitized && sanitized.hasFormatting && sanitized.plainText) {
                event.preventDefault();
                const sel = typeof win.getSelection === 'function' ? win.getSelection() : null;
                if (sel && sel.rangeCount && chatInputEl.contains(sel.anchorNode)) {
                  const range = sel.getRangeAt(0);
                  range.deleteContents();
                  const lastInserted = sanitized.fragment.lastChild;
                  range.insertNode(sanitized.fragment);
                  if (lastInserted) {
                    const after = doc.createRange();
                    after.setStartAfter(lastInserted);
                    after.collapse(true);
                    sel.removeAllRanges();
                    sel.addRange(after);
                  }
                } else {
                  chatInputEl.append(sanitized.fragment);
                }
                chatInputEl.dispatchEvent(new win.Event('input', { bubbles: true }));
                return;
              }
            }
            if (plain) {
              event.preventDefault();
              const normalized = String(plain).replace(/\r\n?|\u2028|\u2029/g, '\n');
              if (typeof doc.execCommand === 'function') {
                doc.execCommand('insertText', false, normalized);
              } else {
                chatInputEl.textContent += normalized;
              }
              chatInputEl.dispatchEvent(new win.Event('input', { bubbles: true }));
            }
          });
          let guestAutoFormatting = false;
          chatInputEl.addEventListener('keydown', (event) => {
            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && !event.isComposing) {
              event.preventDefault();
              void submitAiTurn();
              return;
            }
            if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey) {
              const key = String(event.key || '').toLowerCase();
              if (key === 'b' || key === 'i') {
                event.preventDefault();
                if (typeof doc.execCommand === 'function') {
                  doc.execCommand(key === 'b' ? 'bold' : 'italic', false, null);
                  chatInputEl.dispatchEvent(new win.Event('input', { bubbles: true }));
                }
                return;
              }
            }
            const editHandler = win?.PapyrusMarkdown?.handleComposerEditKey;
            if (!event.isComposing && typeof editHandler === 'function') {
              const sel = typeof win.getSelection === 'function' ? win.getSelection() : null;
              if (editHandler(chatInputEl, doc, sel, event)) {
                guestAutoFormatting = true;
                try {
                  chatInputEl.dispatchEvent(new win.Event('input', { bubbles: true }));
                } finally {
                  guestAutoFormatting = false;
                }
              }
            }
          });
          chatInputEl.addEventListener('input', (event) => {
            if (guestAutoFormatting || event?.isComposing || /^delete/i.test(event?.inputType || '')) return;
            const autoFormat = win?.PapyrusMarkdown?.applyComposerAutoFormat;
            if (typeof autoFormat !== 'function') return;
            const sel = typeof win.getSelection === 'function' ? win.getSelection() : null;
            if (autoFormat(chatInputEl, doc, sel)) {
              guestAutoFormatting = true;
              try {
                chatInputEl.dispatchEvent(new win.Event('input', { bubbles: true }));
              } finally {
                guestAutoFormatting = false;
              }
            }
          });
        }
        const chatSendBtn = aiComposer.element.querySelector('#chatsend');
        if (chatSendBtn) chatSendBtn.setAttribute('data-drop-ai-send', 'true');

        const aiPane = Signal.chatPane({
          document: doc,
          labels: { heading: t('dropGuest.aiHeading') },
          editing: { visible: false },
          comments: { visible: false },
          readerView: { visible: false },
          logMount: aiLog,
          composer: aiComposer,
        });
        aiPane.classList.add('app-sheet');

        const aiTurnBar = Signal.node('p', {
          document: doc,
          className: 'drop-guest-ai-turnbar',
          attributes: { 'data-drop-ai-status': 'true', role: 'status', 'aria-live': 'polite' },
        });
        const toolsRow = aiPane.querySelector('#chat-tools');
        if (toolsRow) toolsRow.after(aiTurnBar);
        else aiPane.prepend(aiTurnBar);

        const chatFollow = win?.PapyrusChatFollow
          ? win.PapyrusChatFollow.bind(aiLog, aiPane.querySelector('#chat-follow-hint'))
          : null;

        const resizeHandle = Signal.node('div', {
          document: doc,
          className: ['pane-separator', 'pane-separator--gap'],
          attributes: {
            id: 'chat-resize-handle',
            role: 'separator',
            'aria-label': t('dropGuest.aiHeading'),
            'aria-orientation': 'vertical',
            'aria-valuemin': '280',
            'aria-valuemax': '340',
            'aria-valuenow': '340',
            tabindex: '0',
          },
        });
        rootEl.append(resizeHandle, aiPane);

        workspaceEls = {
          dropId: snap.bundle.drop_id,
          hasAi: true,
          root: rootEl,
          aiPane,
          aiLog,
          aiTurnBar,
          aiComposer,
          chatFollow,
          resizeHandle,
        };
        mainMount.replaceChildren(rootEl);
        wireChatResize(rootEl, resizeHandle, iframe);
        updateWorkspaceAi(snap);
        return;
      }

      workspaceEls = {
        dropId: snap.bundle.drop_id,
        hasAi: false,
        root: rootEl,
      };
      mainMount.replaceChildren(rootEl);
    }

    function renderStageCard(cardNode) {
      workspaceEls = null;
      frameEl = null;
      frameReady = false;
      mainMount.replaceChildren(Signal.node('div', {
        document: doc,
        className: 'drop-guest-stage-card',
        content: [cardNode],
      }));
    }

    function closeReturnModal() {
      returnModalOpen = false;
      statusMessage = '';
      if (activeDialog) {
        if (activeDialog.open && typeof activeDialog.close === 'function') activeDialog.close();
        activeDialog.remove();
        activeDialog = null;
      }
    }

    function renderReturnModal(snap) {
      if (activeDialog) {
        if (activeDialog.open && typeof activeDialog.close === 'function') activeDialog.close();
        activeDialog.remove();
        activeDialog = null;
      }
      if (!returnModalOpen || uiPhase !== 'workspace' || !snap.bundle) return;

      const sender = senderDisplayName(snap.bundle);
      const noteField = Signal.field({
        document: doc,
        tagName: 'textarea',
        rows: 3,
        label: t('dropGuest.returnNoteLabel', { sender }),
        placeholder: t('dropGuest.returnNotePlaceholder'),
        value: noteInput,
        disabled: isBusy,
        attributes: { 'data-drop-return-note': 'true' },
        onInput: (e) => { noteInput = e.target.value; },
      });
      const confirmNodes = [
        Signal.banner({
          document: doc,
          info: true,
          title: t('dropGuest.returnPrivacyTitle'),
          detail: t('dropGuest.returnPrivacyDetail'),
        }),
        Signal.fieldGroup({
          document: doc,
          label: t('dropGuest.returnNoteLabel', { sender }),
          control: noteField,
          error: statusMessage || null,
        }),
      ];
      if (isBusy) confirmNodes.push(Signal.progress({ document: doc, label: busyLabel || t('dropGuest.returnProgress') }));
      const cancelBtn = Signal.button({
        document: doc,
        variant: 'secondary',
        text: t('dropGuest.returnCancel'),
        disabled: isBusy,
        onClick: () => { closeReturnModal(); },
      });
      const submitBtn = Signal.button({
        document: doc,
        variant: 'primary',
        text: t('dropGuest.returnConfirm'),
        disabled: isBusy,
        attributes: { 'data-drop-confirm-return': 'true' },
        onClick: async () => {
          isBusy = true;
          busyLabel = t('dropGuest.returnProgress');
          statusMessage = '';
          renderReturnModal(controller.getState());
          buildToolbar(controller.getState());
          try {
            await requestFrameSnapshot();
            await controller.submitReturn(noteInput);
            isBusy = false;
            busyLabel = '';
            closeReturnModal();
            uiPhase = 'returned';
            renderAll();
          } catch (err) {
            isBusy = false;
            busyLabel = '';
            statusMessage = err.message || 'Could not send return.';
            renderReturnModal(controller.getState());
            buildToolbar(controller.getState());
          }
        },
      });
      const dialogEl = Signal.dialogShell({
        document: doc,
        title: t('dropGuest.returnDialogTitle', { sender }),
        onClose: () => { closeReturnModal(); },
        body: Signal.dialogBody({
          document: doc,
          rhythm: 'sections',
          content: confirmNodes,
        }),
        actions: Signal.actionGroup({ document: doc, actions: [cancelBtn, submitBtn] }),
      });
      activeDialog = dialogEl;
      doc.body.append(dialogEl);
      if (typeof dialogEl.showModal === 'function') {
        try { dialogEl.showModal(); } catch (_) { dialogEl.setAttribute('open', ''); }
      } else {
        dialogEl.setAttribute('open', '');
      }
    }

    function renderAll() {
      const snap = controller.getState();
      buildHeader(snap);
      buildPrivacyDisclosure(snap);
      buildToolbar(snap);

      if (uiPhase === 'error') {
        closeReturnModal();
        renderStageCard(Signal.card({
          document: doc,
          title: t('dropGuest.errorTitle'),
          supporting: statusMessage || '',
          content: [
            Signal.banner({
              document: doc,
              info: true,
              title: t('dropGuest.errorBannerTitle'),
              detail: statusMessage || t('dropGuest.errorIncomplete'),
            }),
          ],
        }));
        return;
      }

      if (uiPhase === 'loading') {
        renderStageCard(Signal.card({
          document: doc,
          title: t('dropGuest.loadingTitle'),
          content: [Signal.progress({ document: doc, label: t('dropGuest.loadingProgress') })],
        }));
        return;
      }

      if (uiPhase === 'unlock') {
        const codeField = Signal.field({
          document: doc,
          name: 'unlock_code',
          label: t('dropGuest.unlockLabel'),
          placeholder: 'XXXX-XXXX',
          value: unlockCodeInput,
          attributes: { 'data-drop-code-input': 'true', autocomplete: 'one-time-code' },
          onInput: (e) => { unlockCodeInput = e.target.value; },
        });
        const unlockBtn = Signal.button({
          document: doc,
          variant: 'primary',
          text: t('dropGuest.unlockButton'),
          disabled: isBusy,
          attributes: { 'data-drop-unlock-btn': 'true' },
          onClick: async () => {
            isBusy = true;
            busyLabel = t('dropGuest.unlockProgress');
            statusMessage = '';
            renderAll();
            try {
              await controller.unlock(unlockCodeInput);
              uiPhase = 'workspace';
              isBusy = false;
              busyLabel = '';
              renderAll();
            } catch (err) {
              isBusy = false;
              busyLabel = '';
              if (err.code === 'invalid_unlock_code' && Number.isFinite(err.attemptsRemaining)) {
                statusMessage = t('dropGuest.unlockAttemptsRemaining', { count: err.attemptsRemaining });
              } else {
                statusMessage = err.message || t('dropGuest.errorIncomplete');
              }
              if (['drop_locked', 'drop_expired', 'drop_revoked', 'drop_already_returned'].includes(err.code)) {
                uiPhase = 'error';
              }
              renderAll();
            }
          },
        });
        const items = [
          Signal.fieldGroup({
            document: doc,
            label: t('dropGuest.unlockLabel'),
            control: codeField,
            error: statusMessage || null,
          }),
        ];
        if (isBusy) items.push(Signal.progress({ document: doc, label: busyLabel || t('dropGuest.unlockProgress') }));
        renderStageCard(Signal.card({
          document: doc,
          title: t('dropGuest.unlockTitle'),
          supporting: t('dropGuest.unlockSupporting'),
          content: items,
          actions: [unlockBtn],
        }));
        return;
      }

      if (uiPhase === 'returned') {
        closeReturnModal();
        const sender = senderDisplayName(snap.bundle);
        const downloadBtn = Signal.button({
          document: doc,
          variant: 'primary',
          leadingSymbol: 'download',
          text: t('dropGuest.downloadCopy'),
          attributes: { 'data-drop-download-copy': 'true' },
          onClick: () => {
            if (!snap.returnedSummary?.localCopyHtml) return;
            const blob = new Blob([snap.returnedSummary.localCopyHtml], { type: 'text/html;charset=utf-8' });
            const url = URL.createObjectURL(blob);
            const a = doc.createElement('a');
            a.href = url;
            a.download = snap.returnedSummary.filename || 'papyrus-returned.html';
            doc.body.append(a);
            a.click();
            a.remove();
            setTimeout(() => URL.revokeObjectURL(url), 1000);
          },
        });
        renderStageCard(Signal.card({
          document: doc,
          surface: 'success',
          title: t('dropGuest.returnedTitle', { sender }),
          supporting: t('dropGuest.returnedSupporting'),
          actions: [downloadBtn],
        }));
        return;
      }

      if (uiPhase === 'workspace' && snap.bundle) {
        ensureWorkspaceMounted(snap);
        if (returnModalOpen) renderReturnModal(snap);
      }
    }

    renderAll();
    if (!dropId || !effectiveUrlSecret) {
      uiPhase = 'error';
      statusMessage = t('dropGuest.errorIncomplete');
      renderAll();
      return controller;
    }

    try {
      const info = await controller.loadInfo();
      if (['locked', 'expired', 'revoked', 'returned'].includes(info.status)) {
        controller.clearTabState();
        uiPhase = 'error';
        statusMessage = info.status === 'returned'
          ? t('dropGuest.errorAlreadyReturned')
          : t('dropGuest.errorStatus', { status: info.status });
      } else {
        const resumed = await controller.resumeTabSession();
        uiPhase = resumed ? 'workspace' : 'unlock';
      }
    } catch (err) {
      uiPhase = 'error';
      statusMessage = err.message || t('dropGuest.errorIncomplete');
    }
    renderAll();
    return controller;
  }

  if (typeof document !== 'undefined' && typeof window !== 'undefined') {
    const boot = () => {
      if (document.getElementById('drop-guest-root')) {
        void mount({ doc: document, win: window });
      }
    };
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot);
    else boot();
  }

  return {
    filterEntriesByPolicy,
    parseAiEntries,
    parseAiDocument,
    mergeBodyIntoCanonicalHtml,
    buildDropFrameSrcdoc,
    buildGuestSystemPrompt,
    renderMessageBubble,
    buildLocalCopyHtml,
    createSessionController,
    mount,
  };
});
