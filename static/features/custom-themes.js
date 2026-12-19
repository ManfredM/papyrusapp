// REQ-PAP-472 / DET-PAP-496 (issues #2381, #2394): custom color schemes & independent workspace backdrops.
const customThemesStore = (() => {
  const STYLE_ID = 'papyrus-custom-theme-style';
  const HEX_RE = /^#[0-9a-f]{6}$/i;
  const RGBA_RE = /^rgba\(\s*\d{1,3}\s*,\s*\d{1,3}\s*,\s*\d{1,3}\s*,\s*(?:0|1|0?\.\d+|1\.0+)\s*\)$/i;

  let activeObjectUrl = null;
  let stagedPreviewUrls = new Map();
  let backdropGeneration = 0;
  let loadedBackdropFilename = null;
  let state = {
    loaded: false,
    activeId: null,
    themes: [],
    workspaceBackground: null,
    workspaceBackgroundPrompt: '',
    capabilities: {
      ai_available: false,
      ai_model_label: null,
      local_writing_model: false,
      illustration_provider: null,
      illustration_available: false,
    },
  };

  function safeColor(value, fallback) {
    const str = String(value || '').trim();
    if (HEX_RE.test(str) || RGBA_RE.test(str)) return str;
    return fallback;
  }

  function parseHex(raw) {
    if (typeof raw !== 'string') return null;
    const s = raw.trim().replace(/^#/, '');
    if (/^[0-9a-f]{6}$/i.test(s)) {
      return {
        r: parseInt(s.slice(0, 2), 16),
        g: parseInt(s.slice(2, 4), 16),
        b: parseInt(s.slice(4, 6), 16),
      };
    }
    if (/^[0-9a-f]{3}$/i.test(s)) {
      return {
        r: parseInt(s[0] + s[0], 16),
        g: parseInt(s[1] + s[1], 16),
        b: parseInt(s[2] + s[2], 16),
      };
    }
    return null;
  }

  function toHex(rgb) {
    const ch = n => Math.max(0, Math.min(255, Math.round(n))).toString(16).padStart(2, '0');
    return '#' + ch(rgb.r) + ch(rgb.g) + ch(rgb.b);
  }

  function toRgba(rgb, alpha) {
    return `rgba(${Math.round(rgb.r)}, ${Math.round(rgb.g)}, ${Math.round(rgb.b)}, ${alpha.toFixed(2)})`;
  }

  function mixRgb(a, b, targetWeight) {
    const t = Math.max(0, Math.min(1, targetWeight));
    const s = 1 - t;
    return {
      r: Math.round(a.r * s + b.r * t),
      g: Math.round(a.g * s + b.g * t),
      b: Math.round(a.b * s + b.b * t),
    };
  }

  function luminance(rgb) {
    const lin = c => {
      const v = c / 255;
      return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    };
    return 0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b);
  }

  function contrast(a, b) {
    const l1 = luminance(a);
    const l2 = luminance(b);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  }

  const WHITE_RGB = { r: 255, g: 255, b: 255 };
  const BLACK_RGB = { r: 8, g: 10, b: 14 };
  const INK_DARK_RGB = { r: 12, g: 16, b: 22 };

  function bestOnColor(preferred, fill, minRatio = 4.6) {
    if (preferred && contrast(preferred, fill) >= minRatio) return preferred;
    return contrast(WHITE_RGB, fill) >= contrast(INK_DARK_RGB, fill) ? WHITE_RGB : INK_DARK_RGB;
  }

  // Deterministic manual token derivation mirroring Rust's derive_manual_palette:
  // keeps every user-picked role exact while re-deriving dependent shades/badges/glass.
  function deriveManualTokens(seed, dark) {
    const s = seed || {};
    const fallbacks = dark
      ? {
          workspace: '#141923',
          panel: '#1c2330',
          raised: '#252e3f',
          recessed: '#10151d',
          ink: '#eef3fa',
          secondary: '#c4d0e0',
          muted: '#98a7bc',
          accent: '#6ec4ff',
          line: '#2c3749',
          info: '#7ac4ff',
          live: '#4ed6cc',
          caution: '#f5b942',
          success: '#5ed48a',
        }
      : {
          workspace: '#eff3f8',
          panel: '#ffffff',
          raised: '#e2e9f2',
          recessed: '#dfe7f0',
          ink: '#131a24',
          secondary: '#334155',
          muted: '#536278',
          accent: '#165fa8',
          line: '#d2dce8',
          info: '#1e5fa2',
          live: '#0c7c7a',
          caution: '#a8660a',
          success: '#187d48',
        };
    const pick = (key) => parseHex(s[key]) || parseHex(fallbacks[key]);
    const workspace = pick('workspace');
    const panel = pick('panel');
    const raised = parseHex(s.raised) || (dark ? mixRgb(panel, WHITE_RGB, 0.08) : mixRgb(panel, workspace, 0.45));
    const accent = pick('accent');
    const recessed = parseHex(s.recessed) || (dark ? mixRgb(workspace, BLACK_RGB, 0.15) : mixRgb(workspace, accent, 0.07));
    const ink = pick('ink');
    const secondary = parseHex(s.secondary) || mixRgb(ink, panel, 0.28);
    const muted = parseHex(s.muted) || mixRgb(ink, panel, 0.45);
    const onAccent = parseHex(s.on_accent) || bestOnColor(null, accent, 4.6);
    const accentHover = dark ? mixRgb(accent, WHITE_RGB, 0.16) : mixRgb(accent, BLACK_RGB, 0.18);
    const accentSoft = dark ? mixRgb(accent, workspace, 0.72) : mixRgb(accent, panel, 0.84);
    const focus = accent;
    const line = parseHex(s.line) || mixRgb(panel, ink, dark ? 0.18 : 0.14);
    const line2 = mixRgb(line, ink, dark ? 0.18 : 0.14);
    const rule = mixRgb(line2, ink, dark ? 0.18 : 0.16);

    const makeStatus = (key) => {
      const fill = pick(key);
      const onFill = bestOnColor(null, fill, 4.6);
      const soft = dark ? mixRgb(fill, workspace, 0.74) : mixRgb(fill, panel, 0.86);
      return [fill, onFill, soft];
    };
    const [info, onInfo, infoSoft] = makeStatus('info');
    const [live, onLive, liveSoft] = makeStatus('live');
    const [caution, onCaution, cautionSoft] = makeStatus('caution');
    const [success, onSuccess, successSoft] = makeStatus('success');

    const makeBadge = (tone) => {
      const fill = dark ? mixRgb(tone, workspace, 0.64) : mixRgb(tone, panel, 0.76);
      const content = bestOnColor(
        dark ? mixRgb(tone, WHITE_RGB, 0.72) : mixRgb(tone, BLACK_RGB, 0.35),
        fill,
        4.8,
      );
      return [fill, content];
    };
    const [badgePrimaryFill, badgePrimaryContent] = makeBadge(accent);
    const [badgeNeutralFill, badgeNeutralContent] = makeBadge(secondary);
    const [badgeInfoFill, badgeInfoContent] = makeBadge(info);
    const [badgeLiveFill, badgeLiveContent] = makeBadge(live);
    const [badgeCautionFill, badgeCautionContent] = makeBadge(caution);
    const [badgeSuccessFill, badgeSuccessContent] = makeBadge(success);

    const chromeShade = dark ? mixRgb(workspace, BLACK_RGB, 0.35) : mixRgb(workspace, ink, 0.14);
    const note = dark ? mixRgb(accent, panel, 0.70) : mixRgb(accent, panel, 0.80);

    return {
      workspace: toHex(workspace),
      panel: toHex(panel),
      raised: toHex(raised),
      recessed: toHex(recessed),
      chrome_shade: toHex(chromeShade),
      note: toHex(note),
      ink: toHex(ink),
      secondary: toHex(secondary),
      muted: toHex(muted),
      accent: toHex(accent),
      accent_hover: toHex(accentHover),
      on_accent: toHex(onAccent),
      accent_soft: toHex(accentSoft),
      focus: toHex(focus),
      line: toHex(line),
      line_2: toHex(line2),
      rule: toHex(rule),
      info: toHex(info),
      on_info: toHex(onInfo),
      info_soft: toHex(infoSoft),
      live: toHex(live),
      on_live: toHex(onLive),
      live_soft: toHex(liveSoft),
      caution: toHex(caution),
      on_caution: toHex(onCaution),
      caution_soft: toHex(cautionSoft),
      success: toHex(success),
      on_success: toHex(onSuccess),
      success_soft: toHex(successSoft),
      badge_primary_fill: toHex(badgePrimaryFill),
      badge_primary_content: toHex(badgePrimaryContent),
      badge_neutral_fill: toHex(badgeNeutralFill),
      badge_neutral_content: toHex(badgeNeutralContent),
      badge_info_fill: toHex(badgeInfoFill),
      badge_info_content: toHex(badgeInfoContent),
      badge_live_fill: toHex(badgeLiveFill),
      badge_live_content: toHex(badgeLiveContent),
      badge_caution_fill: toHex(badgeCautionFill),
      badge_caution_content: toHex(badgeCautionContent),
      badge_success_fill: toHex(badgeSuccessFill),
      badge_success_content: toHex(badgeSuccessContent),
      glass: toRgba(panel, dark ? 0.92 : 0.88),
      glass_edge: toRgba(ink, dark ? 0.16 : 0.12),
      scrim: toRgba(chromeShade, dark ? 0.50 : 0.30),
    };
  }

  function checkPaletteContrast(tokens, mode = 'light') {
    if (!tokens || typeof tokens !== 'object') return { ok: true, issues: [] };
    const ws = parseHex(tokens.workspace);
    const panel = parseHex(tokens.panel);
    const raised = parseHex(tokens.raised);
    const recessed = parseHex(tokens.recessed);
    if (!ws || !panel || !recessed || !raised) return { ok: true, issues: [] };
    const issues = [];
    for (const [textName, textHex] of [['ink', tokens.ink], ['secondary', tokens.secondary], ['muted', tokens.muted]]) {
      const fg = parseHex(textHex);
      if (!fg) continue;
      for (const [bgName, bg] of [['workspace', ws], ['panel', panel], ['recessed', recessed]]) {
        const ratio = contrast(fg, bg);
        if (ratio < 4.5) issues.push({ mode, pair: `${textName} / ${bgName}`, ratio: Math.round(ratio * 100) / 100, required: 4.5 });
      }
    }
    for (const [label, fgHex, bgHex] of [
      ['on_accent / accent', tokens.on_accent, tokens.accent],
      ['on_info / info', tokens.on_info, tokens.info],
      ['on_live / live', tokens.on_live, tokens.live],
      ['on_caution / caution', tokens.on_caution, tokens.caution],
      ['on_success / success', tokens.on_success, tokens.success],
      ['badge_primary', tokens.badge_primary_content, tokens.badge_primary_fill],
      ['badge_neutral', tokens.badge_neutral_content, tokens.badge_neutral_fill],
    ]) {
      const fg = parseHex(fgHex);
      const bg = parseHex(bgHex);
      if (!fg || !bg) continue;
      const ratio = contrast(fg, bg);
      if (ratio < 4.5) issues.push({ mode, pair: label, ratio: Math.round(ratio * 100) / 100, required: 4.5 });
    }
    const focus = parseHex(tokens.focus);
    if (focus) {
      for (const [bgName, bg] of [['workspace', ws], ['panel', panel], ['recessed', recessed], ['raised', raised]]) {
        const ratio = contrast(focus, bg);
        if (ratio < 3.0) issues.push({ mode, pair: `focus / ${bgName}`, ratio: Math.round(ratio * 100) / 100, required: 3.0 });
      }
    }
    return { ok: issues.length === 0, issues };
  }

  const BUILTIN_STARTER_PALETTES = Object.freeze({
    classic: {
      name: 'Custom Classic',
      description: 'Warm editorial paper and sand tones.',
      light: deriveManualTokens({ workspace: '#f6f2e9', panel: '#fcfaf5', raised: '#ece5d6', recessed: '#e6dfd0', ink: '#26231c', secondary: '#4d4637', muted: '#756b57', accent: '#ab4028', on_accent: '#ffffff', line: '#ddd5c5' }, false),
      dark: deriveManualTokens({ workspace: '#24221b', panel: '#2e2b22', raised: '#38342a', recessed: '#1b1914', ink: '#f4efe2', secondary: '#dbd1b5', muted: '#a99d7c', accent: '#c8542f', on_accent: '#ffffff', line: '#3c3930' }, true),
    },
    grey: {
      name: 'Custom Neutral',
      description: 'Calm balanced stone neutrals.',
      light: deriveManualTokens({ workspace: '#eceae4', panel: '#f8f7f4', raised: '#dad6cd', recessed: '#e3e0d8', ink: '#302e29', secondary: '#57534c', muted: '#68635a', accent: '#ab4028', on_accent: '#ffffff', line: '#d4cfc5' }, false),
      dark: deriveManualTokens({ workspace: '#24221d', panel: '#312e28', raised: '#3f3b34', recessed: '#2b2823', ink: '#f0ede4', secondary: '#e0dace', muted: '#d0c9bb', accent: '#c8542f', on_accent: '#ffffff', line: '#454139' }, true),
    },
    blue: {
      name: 'Custom Blue',
      description: 'Cool slate blue chrome with maritime accents.',
      light: deriveManualTokens({ workspace: '#eff6fb', panel: '#ffffff', raised: '#d7e2e9', recessed: '#e0f5fa', ink: '#101214', secondary: '#30383c', muted: '#3f484d', accent: '#005172', on_accent: '#ffffff', line: '#d9e0e4', info: '#005172', live: '#00b0ca', caution: '#ff8200', success: '#008750' }, false),
      dark: deriveManualTokens({ workspace: '#081b28', panel: '#0d2536', raised: '#163448', recessed: '#0a2030', ink: '#f2f9fd', secondary: '#e0f5fa', muted: '#c1ecf6', accent: '#83d9ee', on_accent: '#01324b', line: '#214c62', info: '#83d9ee', live: '#00b0ca', caution: '#ff8200', success: '#4ac365' }, true),
    },
  });

  function starterDraftForPalette(paletteId) {
    const base = BUILTIN_STARTER_PALETTES[paletteId] || BUILTIN_STARTER_PALETTES.grey;
    return {
      name: base.name,
      description: base.description,
      prompt: '',
      background_prompt: state.workspaceBackgroundPrompt || '',
      light: { ...base.light },
      dark: { ...base.dark },
    };
  }

  function tokenBlock(tokens, dark) {
    const t = tokens || {};
    const ws = safeColor(t.workspace, dark ? '#141923' : '#eff3f8');
    const panel = safeColor(t.panel, dark ? '#1c2330' : '#ffffff');
    const raised = safeColor(t.raised, dark ? '#252e3f' : '#e2e9f2');
    const recessed = safeColor(t.recessed, dark ? '#10151d' : '#dfe7f0');
    const chromeShade = safeColor(t.chrome_shade, dark ? '#000000' : '#cfd8e3');
    const note = safeColor(t.note, dark ? '#223348' : '#dcecf9');
    const ink = safeColor(t.ink, dark ? '#eef3fa' : '#131a24');
    const secondary = safeColor(t.secondary, dark ? '#c4d0e0' : '#334155');
    const muted = safeColor(t.muted, dark ? '#98a7bc' : '#536278');
    const accent = safeColor(t.accent, dark ? '#6ec4ff' : '#165fa8');
    const accentHover = safeColor(t.accent_hover, dark ? '#90d2ff' : '#114a84');
    const onAccent = safeColor(t.on_accent, dark ? '#0a1929' : '#ffffff');
    const accentSoft = safeColor(t.accent_soft, dark ? '#18344e' : '#dbeafe');
    const focus = safeColor(t.focus, accent);
    const line = safeColor(t.line, dark ? '#2c3749' : '#d2dce8');
    const line2 = safeColor(t.line_2, dark ? '#3c4a61' : '#b7c6d8');
    const rule = safeColor(t.rule, dark ? '#4d5d77' : '#94a7be');
    const info = safeColor(t.info, accent);
    const onInfo = safeColor(t.on_info, onAccent);
    const infoSoft = safeColor(t.info_soft, accentSoft);
    const live = safeColor(t.live, dark ? '#4cd4c7' : '#0f766e');
    const onLive = safeColor(t.on_live, dark ? '#08211f' : '#ffffff');
    const liveSoft = safeColor(t.live_soft, dark ? '#123834' : '#d5f3ef');
    const caution = safeColor(t.caution, dark ? '#f0b849' : '#a86508');
    const onCaution = safeColor(t.on_caution, dark ? '#221806' : '#ffffff');
    const cautionSoft = safeColor(t.caution_soft, dark ? '#3b2e12' : '#fef3c7');
    const success = safeColor(t.success, dark ? '#62cc86' : '#167948');
    const onSuccess = safeColor(t.on_success, dark ? '#082112' : '#ffffff');
    const successSoft = safeColor(t.success_soft, dark ? '#153422' : '#dcfce7');
    const glass = safeColor(t.glass, dark ? 'rgba(22, 28, 38, 0.92)' : 'rgba(255, 255, 255, 0.88)');
    const glassEdge = safeColor(t.glass_edge, dark ? 'rgba(238, 243, 250, 0.16)' : 'rgba(19, 26, 36, 0.12)');
    const scrim = safeColor(t.scrim, dark ? 'rgba(0, 0, 0, 0.50)' : 'rgba(19, 26, 36, 0.30)');
    const badgePrimaryFill = safeColor(t.badge_primary_fill, accentSoft);
    const badgePrimaryContent = safeColor(t.badge_primary_content, accent);
    const badgeNeutralFill = safeColor(t.badge_neutral_fill, recessed);
    const badgeNeutralContent = safeColor(t.badge_neutral_content, secondary);
    const badgeInfoFill = safeColor(t.badge_info_fill, infoSoft);
    const badgeInfoContent = safeColor(t.badge_info_content, info);
    const badgeLiveFill = safeColor(t.badge_live_fill, liveSoft);
    const badgeLiveContent = safeColor(t.badge_live_content, live);
    const badgeCautionFill = safeColor(t.badge_caution_fill, cautionSoft);
    const badgeCautionContent = safeColor(t.badge_caution_content, caution);
    const badgeSuccessFill = safeColor(t.badge_success_fill, successSoft);
    const badgeSuccessContent = safeColor(t.badge_success_content, success);

    const rootVars = [
      `color-scheme: ${dark ? 'dark' : 'light'};`,
      `--bg: ${ws};`,
      `--panel: ${panel};`,
      `--panel-2: ${raised};`,
      `--sunk: ${recessed};`,
      `--ink: ${ink};`,
      `--ink-2: ${secondary};`,
      `--dim: ${muted};`,
      `--line: ${line};`,
      `--line-2: ${line2};`,
      `--rule: ${rule};`,
      `--primary: ${accent};`,
      `--primary-hover: ${accentHover};`,
      `--on-primary: ${onAccent};`,
      `--primary-soft: ${accentSoft};`,
      `--focus: ${focus};`,
      `--info: ${info};`,
      `--on-info: ${onInfo};`,
      `--info-soft: ${infoSoft};`,
      `--live: ${live};`,
      `--on-live: ${onLive};`,
      `--live-soft: ${liveSoft};`,
      `--caution: ${caution};`,
      `--on-caution: ${onCaution};`,
      `--caution-soft: ${cautionSoft};`,
      `--success: ${success};`,
      `--on-success: ${onSuccess};`,
      `--success-soft: ${successSoft};`,
      `--badge-primary-fill: ${badgePrimaryFill};`,
      `--badge-primary-content: ${badgePrimaryContent};`,
      `--badge-neutral-fill: ${badgeNeutralFill};`,
      `--badge-neutral-content: ${badgeNeutralContent};`,
      `--badge-info-fill: ${badgeInfoFill};`,
      `--badge-info-content: ${badgeInfoContent};`,
      `--badge-live-fill: ${badgeLiveFill};`,
      `--badge-live-content: ${badgeLiveContent};`,
      `--badge-caution-fill: ${badgeCautionFill};`,
      `--badge-caution-content: ${badgeCautionContent};`,
      `--badge-success-fill: ${badgeSuccessFill};`,
      `--badge-success-content: ${badgeSuccessContent};`,
      `--glass: ${glass};`,
      `--glass-edge: ${glassEdge};`,
      `--scrim: ${scrim};`,
      `--chrome-shade: ${chromeShade};`,
      '--workspace-grid: none;',
      '--surface-workspace: var(--bg);',
      '--surface-panel: var(--panel);',
      '--surface-raised: var(--panel-2);',
      '--surface-selected: var(--sunk);',
      '--surface-recessed: var(--sunk);',
      '--surface-text-field: var(--surface-panel);',
      '--surface-chrome: color-mix(in srgb, var(--chrome-shade) var(--chrome-shade-share), var(--surface-panel));',
      '--content-primary: var(--ink);',
      '--content-secondary: var(--ink-2);',
      '--content-muted: var(--dim);',
      '--surface-hover: var(--panel-2);',
      `--surface-preview-insight-paper: ${note};`,
      '--surface-preview-insight: color-mix(in srgb, var(--surface-preview-insight-paper) 92%, transparent);',
      '--surface-insight-connection: color-mix(in srgb, var(--info) 8%, var(--panel));',
      '--overlay-surface: var(--glass);',
      '--overlay-edge: var(--glass-edge);',
      '--overlay-scrim: var(--scrim);',
    ].join(' ');

    const bodyVars = [
      `--bg: ${ws};`,
      `--panel: ${panel};`,
      `--panel-2: ${raised};`,
      `--sunk: ${recessed};`,
      `--ink: ${ink};`,
      `--ink-2: ${secondary};`,
      `--dim: ${muted};`,
      '--surface-workspace: var(--bg);',
      '--surface-panel: var(--panel);',
      '--surface-raised: var(--panel-2);',
      '--surface-selected: var(--sunk);',
      '--surface-recessed: var(--sunk);',
      '--surface-text-field: var(--surface-panel);',
      '--surface-chrome: color-mix(in srgb, var(--chrome-shade) var(--chrome-shade-share), var(--surface-panel));',
      '--content-primary: var(--ink);',
      '--content-secondary: var(--ink-2);',
      '--content-muted: var(--dim);',
      '--surface-hover: var(--panel-2);',
      `--overlay-surface: ${glass};`,
      '--control-context-surface-workspace: var(--bg);',
      '--control-context-surface-panel: var(--panel);',
      '--control-context-surface-raised: var(--panel-2);',
      '--control-context-surface-recessed: var(--sunk);',
      '--control-context-content-primary: var(--ink);',
      '--control-context-content-secondary: var(--ink-2);',
      '--control-context-content-muted: var(--dim);',
      '--control-context-surface-hover: var(--panel-2);',
      '--control-button-surface: var(--surface-raised);',
      '--control-button-content: var(--content-primary);',
      '--control-button-hover-edge: var(--content-secondary);',
      `--control-primary-icon-content: color-mix(in srgb, var(--primary) ${dark ? '40%' : '100%'}, ${dark ? 'var(--content-primary)' : 'var(--primary)'});`,
      `--control-primary-icon-hover-fill: color-mix(in srgb, var(--primary) ${dark ? '40%' : '16%'}, var(--surface-raised));`,
      `--control-primary-icon-hover-content: color-mix(in srgb, var(--primary) ${dark ? '25%' : '100%'}, ${dark ? 'var(--content-primary)' : 'var(--primary)'});`,
      `--control-primary-icon-disabled-content: color-mix(in srgb, var(--primary) ${dark ? '55%' : '45%'}, var(--content-primary));`,
    ].join(' ');

    return { rootVars, bodyVars };
  }

  function buildCustomThemeCss(theme) {
    if (!theme || typeof theme !== 'object') return '';
    const light = tokenBlock(theme.light, false);
    const dark = tokenBlock(theme.dark, true);
    return [
      `html:root[data-library-palette][data-custom-theme] { ${light.rootVars} }`,
      `html[data-library-palette][data-custom-theme] body { ${light.bodyVars} }`,
      `html:root[data-library-palette][data-custom-theme][data-mode="dark"] { ${dark.rootVars} }`,
      `html[data-library-palette][data-custom-theme][data-mode="dark"] body { ${dark.bodyVars} }`,
      '@media (prefers-color-scheme: dark) {',
      `  html:root[data-library-palette][data-custom-theme]:not([data-mode="light"]) { ${dark.rootVars} }`,
      `  html[data-library-palette][data-custom-theme]:not([data-mode="light"]) body { ${dark.bodyVars} }`,
      '}',
    ].join('\n');
  }

  function ensureStyleNode(doc) {
    let style = doc.getElementById(STYLE_ID);
    if (!style) {
      style = doc.createElement('style');
      style.id = STYLE_ID;
      (doc.head || doc.documentElement).appendChild(style);
    }
    return style;
  }

  function setBackdropUrl(doc, url, ownedBlobUrl, filename = null) {
    const root = doc.documentElement;
    if (activeObjectUrl && activeObjectUrl !== ownedBlobUrl) {
      try { URL.revokeObjectURL(activeObjectUrl); } catch (_) {}
      activeObjectUrl = null;
    }
    if (!url) {
      delete root.dataset.workspaceBackdrop;
      root.style.removeProperty('--workspace-backdrop-image');
      loadedBackdropFilename = null;
      return;
    }
    activeObjectUrl = ownedBlobUrl || null;
    loadedBackdropFilename = filename;
    root.dataset.workspaceBackdrop = 'true';
    root.style.setProperty('--workspace-backdrop-image', 'url("' + String(url).replace(/["\\]/g, '\\$&') + '")');
  }

  async function fetchAuthorizedBlobUrl(apiUrl, signal) {
    if (typeof fetch !== 'function' || typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') {
      return null;
    }
    const headers = typeof token === 'string' && token ? { Authorization: 'Bearer ' + token } : {};
    const res = await fetch(apiUrl, { headers, signal });
    if (!res.ok) return null;
    const blob = await res.blob();
    return URL.createObjectURL(blob);
  }

  // Removes ONLY custom scheme overrides — independent workspace backdrop stays intact (issue #2394).
  function clearCustomTheme(options = {}) {
    const doc = options.document || document;
    const root = doc.documentElement;
    delete root.dataset.customTheme;
    const style = doc.getElementById(STYLE_ID);
    if (style && style.parentNode) style.parentNode.removeChild(style);
  }

  function clearWorkspaceBackground(options = {}) {
    const doc = options.document || document;
    backdropGeneration += 1;
    setBackdropUrl(doc, null, null, null);
  }

  async function applyWorkspaceBackground(metaOrOptions = null, options = {}) {
    const doc = options.document || document;
    const opts = (metaOrOptions && (metaOrOptions.blobUrl || metaOrOptions.apiUrl))
      ? metaOrOptions
      : options;
    const meta = (metaOrOptions && !metaOrOptions.blobUrl && !metaOrOptions.apiUrl)
      ? metaOrOptions
      : null;

    if (!meta && !opts.blobUrl && !opts.apiUrl) {
      clearWorkspaceBackground({ document: doc });
      return null;
    }
    if (opts.blobUrl) {
      backdropGeneration += 1;
      setBackdropUrl(doc, opts.blobUrl, opts.ownsBlobUrl ? opts.blobUrl : null, meta?.filename || null);
      return opts.blobUrl;
    }
    const filename = meta?.filename || null;
    if (filename && loadedBackdropFilename === filename && activeObjectUrl && doc.documentElement.dataset.workspaceBackdrop === 'true') {
      return activeObjectUrl;
    }
    const apiUrl = opts.apiUrl || '/api/appearance/workspace-background';
    const gen = ++backdropGeneration;
    try {
      const blobUrl = await fetchAuthorizedBlobUrl(apiUrl);
      if (gen !== backdropGeneration) {
        if (blobUrl) try { URL.revokeObjectURL(blobUrl); } catch (_) {}
        return null;
      }
      if (blobUrl) {
        setBackdropUrl(doc, blobUrl, blobUrl, filename);
        return blobUrl;
      }
      setBackdropUrl(doc, null, null, null);
      return null;
    } catch (_) {
      if (gen === backdropGeneration) setBackdropUrl(doc, null, null, null);
      return null;
    }
  }

  async function applyCustomTheme(theme, options = {}) {
    if (!theme) {
      clearCustomTheme(options);
      return;
    }
    const doc = options.document || document;
    const root = doc.documentElement;
    const style = ensureStyleNode(doc);
    style.textContent = buildCustomThemeCss(theme);
    root.dataset.customTheme = options.preview ? 'preview' : (theme.id || 'custom');

    if (options.backgroundBlobUrl) {
      await applyWorkspaceBackground(null, {
        document: doc,
        blobUrl: options.backgroundBlobUrl,
        ownsBlobUrl: Boolean(options.ownsBlobUrl),
      });
    } else if (options.backgroundApiUrl) {
      await applyWorkspaceBackground(null, {
        document: doc,
        apiUrl: options.backgroundApiUrl,
      });
    }
  }

  async function loadCustomThemes() {
    if (typeof api !== 'function') return state;
    const payload = await api('/appearance/custom-themes');
    await applyStatePayload(payload);
    return state;
  }

  async function applyStatePayload(payload, options = {}) {
    const hasWorkspaceBg = Boolean(payload && Object.prototype.hasOwnProperty.call(payload, 'workspace_background'));
    state = {
      ...state,
      loaded: true,
      activeId: Object.prototype.hasOwnProperty.call(payload || {}, 'active_theme_id') ? (payload.active_theme_id ?? null) : state.activeId,
      themes: Array.isArray(payload?.themes) ? payload.themes : state.themes,
      workspaceBackground: hasWorkspaceBg ? (payload.workspace_background || null) : state.workspaceBackground,
      workspaceBackgroundPrompt: Object.prototype.hasOwnProperty.call(payload || {}, 'workspace_background_prompt')
        ? (payload.workspace_background_prompt || '')
        : state.workspaceBackgroundPrompt,
      capabilities: payload?.capabilities || state.capabilities,
    };
    const jobs = [];
    if (options.applyActive !== false) {
      const active = state.activeId ? state.themes.find(t => t.id === state.activeId) : null;
      jobs.push(applyCustomTheme(active || null));
    }
    if (options.applyBackdrop !== false) {
      jobs.push(applyWorkspaceBackground(state.workspaceBackground));
    }
    await Promise.all(jobs);
  }

  async function fetchPreviewBlobUrl(tokenKey, apiUrl) {
    if (stagedPreviewUrls.has(tokenKey)) return stagedPreviewUrls.get(tokenKey);
    const blobUrl = await fetchAuthorizedBlobUrl(apiUrl);
    if (blobUrl) stagedPreviewUrls.set(tokenKey, blobUrl);
    return blobUrl;
  }

  function revokeStagedPreviews(keepKey = null) {
    for (const [key, url] of stagedPreviewUrls.entries()) {
      if (key === keepKey) continue;
      if (url !== activeObjectUrl) {
        try { URL.revokeObjectURL(url); } catch (_) {}
      }
      stagedPreviewUrls.delete(key);
    }
  }

  const exported = Object.freeze({
    STYLE_ID,
    BUILTIN_STARTER_PALETTES,
    starterDraftForPalette,
    deriveManualTokens,
    checkPaletteContrast,
    buildCustomThemeCss,
    applyCustomTheme,
    clearCustomTheme,
    applyWorkspaceBackground,
    clearWorkspaceBackground,
    load: loadCustomThemes,
    applyStatePayload,
    fetchPreviewBlobUrl,
    revokeStagedPreviews,
    snapshot: () => ({ ...state, themes: [...state.themes] }),
  });

  if (typeof window !== 'undefined') {
    window.PapyrusCustomThemes = exported;
  }
  return exported;
})();
