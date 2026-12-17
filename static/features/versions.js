  // REQ-PAP-468, REQ-PAP-469 / DET-PAP-492, DET-PAP-493 (issue #2359):
  // Collapsible horizontal top version timeline, immutable historical preview,
  // script-free visual inline diff + stepper, proof/sharing inspection, and
  // exact-version Download/Share delivery.
  const VersionTimelineState = window.PapyrusVersionTimelineState;
  const versionTimelineHost = el('version-timeline-host');
  const versionSideBySideEl = el('version-side-by-side');
  const versionPaneFromMountEl = el('version-pane-from-mount');
  const versionPaneToMountEl = el('version-pane-to-mount');
  const versionPaneFromLabelEl = el('version-pane-from-label');
  const versionPaneToLabelEl = el('version-pane-to-label');
  let versionPaneFromEl = el('version-pane-from');
  let versionPaneToEl = el('version-pane-to');
  let versionTimelineState = VersionTimelineState.createInitialState();
  let versionRenderSeq = 0;
  let versionChangeBarOpen = false;
  let versionBadgeObserver = null;
  const versionThumbnailCache = new Map();
  let versionPopoverEl = null;
  let versionPopoverKey = null;
  let versionPopoverAnchor = null;
  let versionPopoverHideTimer = null;
  let versionPopoverSuppressKey = null;
  let cachedLiveSnapshot = null;

  function formatVersionTimestamp(iso) {
    if (!iso) return '';
    try {
      return typeof formatDate === 'function' ? formatDate(iso) : String(iso);
    } catch (_) {
      return String(iso);
    }
  }

  function formatShortTime(iso) {
    if (!iso) return '';
    try {
      const dt = new Date(iso);
      if (Number.isNaN(dt.getTime())) return formatVersionTimestamp(iso);
      const now = new Date();
      const sameDay = dt.getFullYear() === now.getFullYear()
        && dt.getMonth() === now.getMonth()
        && dt.getDate() === now.getDate();
      if (sameDay && typeof Intl !== 'undefined' && typeof Intl.DateTimeFormat === 'function') {
        return new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' }).format(dt);
      }
      if (typeof Intl !== 'undefined' && typeof Intl.DateTimeFormat === 'function') {
        return new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(dt);
      }
    } catch (_) {}
    return formatVersionTimestamp(iso);
  }

  function formatShortTitle(node) {
    if (!node) return '';
    if (node.kind === 'working_draft') return t('versionTimeline.shortDraft');
    return t('versionTimeline.shortVersion', { version: node.version });
  }

  function formatShareMeta(node) {
    if (!node) return '';
    const parts = [];
    if (node.authorLabel && !node.ownNode) parts.push(node.authorLabel);
    if (node.shareCount > 0) parts.push(t('versionTimeline.sharedCount', { count: node.shareCount }));
    return parts.join(' · ');
  }

  function isVersionTimelineOpen() {
    return Boolean(versionTimelineState.open);
  }

  function isVersionViewActive() {
    return versionTimelineState.mode === 'preview' || versionTimelineState.mode === 'compare';
  }

  function activeVersionViewPayload() {
    return VersionTimelineState.buildActiveVersionView(versionTimelineState);
  }

  function selectedVersionNode() {
    const nodes = versionTimelineState.nodes || [];
    return nodes.find((n) => n.key === versionTimelineState.selectedKey) || null;
  }

  function diffFocusIdForIndex(diff, idx) {
    const changes = Array.isArray(diff?.changes) ? diff.changes : [];
    if (!changes.length) return null;
    const clamped = Math.max(0, Math.min(changes.length - 1, idx));
    return changes[clamped].id;
  }

  function postDiffFocus(changeId) {
    if (changeId == null || !canvasEl || !canvasEl.contentWindow) return;
    canvasEl.contentWindow.postMessage({ type: 'papyrus-diff-focus', id: changeId }, '*');
  }

  function invalidateVersionCanvasCache() {
    if (typeof invalidateCanvasRenderCache === 'function') invalidateCanvasRenderCache();
  }

  function stepDiffChange(delta) {
    const changes = Array.isArray(versionTimelineState.diff?.changes) ? versionTimelineState.diff.changes : [];
    if (!changes.length) return;
    const nextIdx = Math.max(0, Math.min(changes.length - 1, versionTimelineState.diffIndex + delta));
    versionTimelineState = {
      ...versionTimelineState,
      diffIndex: nextIdx,
      selectedChange: changes[nextIdx] || null,
    };
    renderVersionTimeline();
    postDiffFocus(diffFocusIdForIndex(versionTimelineState.diff, nextIdx));
  }

  function wrapReadOnlyVersionHtml(rawHtml) {
    const body = typeof withoutAttributionBanner === 'function' ? withoutAttributionBanner(String(rawHtml || '')) : String(rawHtml || '');
    const cspMeta = typeof canvasContainmentCspMeta === 'function'
      ? canvasContainmentCspMeta()
      : '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; style-src \'unsafe-inline\';">';
    const lockStyle = '<style data-papyrus-version-readonly>html,body{cursor:default!important}[contenteditable]{pointer-events:none!important;-webkit-user-modify:read-only!important}</style>';
    if (/<head[^>]*>/i.test(body)) {
      return body.replace(/<head[^>]*>/i, (m) => m + cspMeta + lockStyle);
    }
    return '<!doctype html><html><head><meta charset="utf-8">' + cspMeta + lockStyle + '</head><body>' + body + '</body></html>';
  }

  function wrapDiffHtml(renderedDiffHtml) {
    const nonce = (window.crypto && typeof window.crypto.randomUUID === 'function')
      ? window.crypto.randomUUID().replace(/[^a-zA-Z0-9]/g, '')
      : String(Date.now());
    const csp = '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; style-src \'unsafe-inline\'; script-src \'nonce-' + nonce + '\';">';
    const styles = [
      '<style>',
      'body{font-family:var(--font-body,system-ui,-apple-system,sans-serif);color:#1f1d19;background:#fff;margin:0;padding:28px 36px;line-height:1.55;}',
      '.papyrus-diff-doc{max-width:740px;margin:0 auto;display:grid;gap:14px;}',
      '.papyrus-diff-block{padding:10px 14px;border-radius:8px;border:1px solid rgba(35,32,26,.12);transition:outline-color 140ms ease,background-color 140ms ease;}',
      '.papyrus-diff-block[data-diff-change]{cursor:pointer;}',
      '.papyrus-diff-block--added{background:rgba(46,125,50,.07);border-color:rgba(46,125,50,.28);}',
      '.papyrus-diff-block--removed{background:rgba(180,35,28,.07);border-color:rgba(180,35,28,.28);}',
      '.papyrus-diff-block--modified{background:rgba(38,93,142,.05);border-color:rgba(38,93,142,.25);}',
      '.papyrus-diff-callout{background:rgba(196,154,61,.12);border-color:rgba(196,154,61,.4);}',
      '.papyrus-diff-block.papyrus-diff-active{outline:2px solid #9f2d20;outline-offset:2px;}',
      '.papyrus-diff-tag{display:inline-block;font-size:12px;font-weight:600;letter-spacing:.02em;padding:2px 8px;border-radius:999px;background:rgba(35,32,26,.08);margin-bottom:6px;}',
      'ins.papyrus-diff-ins{background:rgba(46,125,50,.20);text-decoration:none;border-radius:3px;padding:0 2px;}',
      'del.papyrus-diff-del{background:rgba(180,35,28,.16);text-decoration:line-through;border-radius:3px;padding:0 2px;}',
      '.papyrus-diff-thumb{display:flex;flex-wrap:wrap;gap:12px;margin-top:8px;}',
      '.papyrus-diff-thumb img{max-width:160px;max-height:110px;border-radius:6px;border:1px solid rgba(35,32,26,.15);object-fit:contain;}',
      'table.papyrus-diff-table{width:100%;border-collapse:collapse;margin-top:6px;}',
      'table.papyrus-diff-table td,table.papyrus-diff-table th{border:1px solid rgba(35,32,26,.16);padding:6px 8px;text-align:left;}',
      'td.papyrus-diff-cell-added{background:rgba(46,125,50,.14);}',
      'td.papyrus-diff-cell-removed{background:rgba(180,35,28,.14);}',
      '</style>',
    ].join('');
    const bridge = [
      '<scr' + 'ipt nonce="' + nonce + '">',
      '(function(){',
      'function focusChange(id){',
      'document.querySelectorAll(".papyrus-diff-active").forEach(function(el){el.classList.remove("papyrus-diff-active");});',
      'if(id==null)return;',
      'var target=document.querySelector("[data-diff-change=\\""+String(id)+"\\"]");',
      'if(!target)return;',
      'target.classList.add("papyrus-diff-active");',
      'if(typeof target.scrollIntoView==="function")target.scrollIntoView({behavior:"smooth",block:"center"});',
      '}',
      'window.addEventListener("message",function(ev){',
      'if(ev&&ev.data&&ev.data.type==="papyrus-diff-focus"){focusChange(ev.data.id);}',
      '});',
      'document.addEventListener("click",function(ev){',
      'var el=ev.target&&ev.target.closest?ev.target.closest("[data-diff-change]"):null;',
      'if(!el)return;',
      'var id=Number(el.getAttribute("data-diff-change"));',
      'focusChange(id);',
      'window.parent.postMessage({type:"papyrus-diff-select",changeId:id,kind:el.getAttribute("data-diff-kind")||"",targetId:el.getAttribute("data-diff-target-id")||"",summary:el.textContent.trim().slice(0,160)},"*");',
      '});',
      '})();',
      '</scr' + 'ipt>',
    ].join('');
    return '<!doctype html><html><head><meta charset="utf-8">' + csp + styles + '</head><body>' + String(renderedDiffHtml || '') + bridge + '</body></html>';
  }

  function isSideBySideViewport() {
    if (typeof window === 'undefined') return false;
    if (typeof window.matchMedia === 'function') {
      return Boolean(window.matchMedia('(min-width: 1024px)').matches);
    }
    return Number(window.innerWidth || 0) >= 1024;
  }

  function ensureSideBySideFrame(mountEl, existingEl, id) {
    if (existingEl && (!mountEl || !mountEl.childNodes || existingEl.parentNode === mountEl || existingEl.isConnected !== false)) {
      return existingEl;
    }
    const frame = document.createElement('iframe');
    frame.id = id;
    frame.className = 'version-side-by-side__frame';
    frame.setAttribute('sandbox', 'allow-scripts allow-downloads allow-pointer-lock');
    if (mountEl) {
      if (typeof mountEl.replaceChildren === 'function') mountEl.replaceChildren(frame);
      else if (typeof mountEl.appendChild === 'function') mountEl.appendChild(frame);
    }
    return frame;
  }

  function hideSideBySidePanes() {
    if (versionSideBySideEl) versionSideBySideEl.hidden = true;
    if (versionPaneFromEl) versionPaneFromEl.srcdoc = '';
    if (versionPaneToEl) versionPaneToEl.srcdoc = '';
    if (versionPaneFromMountEl && typeof versionPaneFromMountEl.replaceChildren === 'function') {
      versionPaneFromMountEl.replaceChildren();
      versionPaneFromEl = null;
    }
    if (versionPaneToMountEl && typeof versionPaneToMountEl.replaceChildren === 'function') {
      versionPaneToMountEl.replaceChildren();
      versionPaneToEl = null;
    }
    if (canvasEl) canvasEl.hidden = false;
  }

  function readStateJsonFromBody(bodyHtml) {
    if (typeof documentStateText === 'function') {
      return documentStateText(bodyHtml);
    }
    const source = String(bodyHtml || '');
    const open = source.match(/<script\b[^>]*\bdata-papyrus-state\b[^>]*>/i);
    if (!open) return '';
    const start = open.index + open[0].length;
    const end = source.toLowerCase().indexOf('</script>', start);
    return end < 0 ? '' : source.slice(start, end);
  }

  function buildInlineReadOnlyStateScript(rawStateText) {
    if (typeof readOnlyStateHelper === 'function') {
      return readOnlyStateHelper(rawStateText);
    }
    const raw = String(rawStateText || '').trim();
    let literal = '{}';
    if (raw) {
      try {
        const parsed = JSON.parse(raw);
        if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
          literal = JSON.stringify(parsed).replace(/</g, '\\u003c');
        }
      } catch (_) {}
    }
    return '(function(){var value=' + literal + ';' +
      'if(!value||typeof value!=="object"||Array.isArray(value))value={};' +
      'function copy(v){try{return JSON.parse(JSON.stringify(v));}catch(e){return {};}}' +
      'window.papyrus=window.papyrus||{};' +
      'window.papyrus.state={get:function(){return copy(value);},set:function(){return Promise.resolve({saved:false,reason:"read-only"});},delete:function(){return Promise.resolve({saved:false,reason:"read-only"});}};' +
      'window.papyrus.chat={send:function(){return Promise.reject(new Error("read-only"));}};' +
      '})();';
  }

  async function captureLiveDraftSnapshot() {
    if (!current || current.immutable) return null;
    if (typeof flushStateWrite === 'function') {
      await flushStateWrite(current.id).catch(() => {});
    }
    const canvasShowsLiveDoc = Boolean(canvasEl && !canvasEl.hidden && !(canvasEl.dataset && canvasEl.dataset.versionView));
    if (canvasShowsLiveDoc && typeof requestLiveCanvasSnapshot === 'function') {
      const snap = await requestLiveCanvasSnapshot();
      if (snap && typeof snap.html === 'string' && snap.html.trim()) {
        cachedLiveSnapshot = {
          docId: current.id,
          body: currentBody || '',
          html: snap.html,
          controls: Array.isArray(snap.controls) ? snap.controls : [],
        };
      }
    }
    if (cachedLiveSnapshot && cachedLiveSnapshot.docId === current.id && cachedLiveSnapshot.body === (currentBody || '')) {
      return cachedLiveSnapshot;
    }
    return null;
  }

  function wrapSideBySideHtml(rawHtml, paneName) {
    const body = typeof withoutAttributionBanner === 'function' ? withoutAttributionBanner(String(rawHtml || '')) : String(rawHtml || '');
    const cspMeta = typeof canvasContainmentCspMeta === 'function'
      ? canvasContainmentCspMeta()
      : '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; font-src data:; style-src \'unsafe-inline\'; script-src \'unsafe-inline\';">';
    const lockStyle = '<style data-papyrus-version-readonly>html,body{cursor:default!important}[contenteditable]{pointer-events:none!important;-webkit-user-modify:read-only!important}</style>';
    const syncScript = [
      '<scr' + 'ipt>',
      '(function(){',
      'var syncing=false;',
      'var pane=' + JSON.stringify(String(paneName || '')) + ';',
      'function scrollMax(){var d=document.documentElement||document.body;return Math.max(0,(d?d.scrollHeight:0)-window.innerHeight);}',
      'window.addEventListener("scroll",function(){',
      'if(syncing)return;',
      'var max=scrollMax();',
      'var ratio=max>0?window.scrollY/max:0;',
      'window.parent.postMessage({type:"papyrus-sbs-scroll",pane:pane,ratio:ratio},"*");',
      '});',
      'window.addEventListener("message",function(ev){',
      'if(!ev||!ev.data||ev.data.type!=="papyrus-sbs-scroll-to")return;',
      'var max=scrollMax();',
      'var ratio=Math.max(0,Math.min(1,Number(ev.data.ratio)||0));',
      'syncing=true;',
      'window.scrollTo(0,ratio*max);',
      'setTimeout(function(){syncing=false;},30);',
      '});',
      '})();',
      '</scr' + 'ipt>',
    ].join('');
    if (/<head[^>]*>/i.test(body)) {
      return body.replace(/<head[^>]*>/i, (m) => m + cspMeta + lockStyle + syncScript);
    }
    return '<!doctype html><html><head><meta charset="utf-8">' + cspMeta + lockStyle + syncScript + '</head><body>' + body + '</body></html>';
  }

  function buildLiveDraftStandaloneHtml(snapshot = null, useRenderedBody = false) {
    const styleEl = document.getElementById('design-style');
    const rawCss = styleEl ? styleEl.textContent : '';
    const css = (typeof webFonts !== 'undefined' && webFonts && typeof webFonts.css === 'function') ? webFonts.css(rawCss) : rawCss;
    const rawBody = useRenderedBody && snapshot && typeof snapshot.html === 'string' && snapshot.html.trim()
      ? snapshot.html
      : (currentBody || '');
    const body = (typeof webFonts !== 'undefined' && webFonts && typeof webFonts.html === 'function')
      ? webFonts.html(rawBody)
      : rawBody;
    const safeCss = String(css || '').replace(/<\/style/gi, '<\\/style');
    const stateScript = buildInlineReadOnlyStateScript(readStateJsonFromBody(currentBody || ''));
    const controls = Array.isArray(snapshot?.controls) ? snapshot.controls : [];
    const controlsReplay = controls.length
      ? '<scr' + 'ipt>(function(){function applyControls(){var items=' +
        JSON.stringify(controls).replace(/</g, '\\u003c') +
        ';for(var i=0;i<items.length;i++){var item=items[i],target=null;' +
        'if(item.id)target=document.getElementById(item.id);' +
        'if(!target&&item.name){var named=document.getElementsByName(item.name);if(named.length===1)target=named[0];}' +
        'if(!target){var list=item.tag==="input"?document.querySelectorAll("input:not([type=hidden])"):document.querySelectorAll(item.tag);target=list[item.idx]||null;}' +
        'if(!target)continue;' +
        'if(item.tag==="input"){if(item.type==="checkbox"||item.type==="radio")target.checked=Boolean(item.checked);else if(typeof item.value==="string")target.value=item.value;}' +
        'else if(item.tag==="textarea"&&typeof item.value==="string"){target.value=item.value;}' +
        'else if(item.tag==="select"&&typeof item.selectedIndex==="number"){target.selectedIndex=item.selectedIndex;}}}' +
        'if(document.readyState==="loading")document.addEventListener("DOMContentLoaded",applyControls,{once:true});else applyControls();})();</scr' + 'ipt>'
      : '';
    return '<!doctype html><html><head><meta charset="utf-8">' +
      '<link rel="stylesheet" href="/tokens.css"><link rel="stylesheet" href="/components.css">' +
      '<style>' + safeCss + '</style>' +
      '<style data-papyrus-state-boot>html[data-papyrus-state-booting] body{display:none!important}</style>' +
      '<scr' + 'ipt>' + stateScript + '</scr' + 'ipt>' +
      '</head><body>' + body + controlsReplay + '</body></html>';
  }

  function wrapThumbnailHtml(rawHtml) {
    let body = typeof withoutAttributionBanner === 'function' ? withoutAttributionBanner(String(rawHtml || '')) : String(rawHtml || '');
    body = body.replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, '');
    const csp = '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; font-src data:; style-src \'unsafe-inline\';">';
    const thumbStyle = '<style data-papyrus-thumb>html,body{overflow:hidden!important;pointer-events:none!important;user-select:none!important;}</style>';
    if (/<head[^>]*>/i.test(body)) {
      return body.replace(/<head[^>]*>/i, (m) => m + csp + thumbStyle);
    }
    return '<!doctype html><html><head><meta charset="utf-8">' + csp + thumbStyle + '</head><body>' + body + '</body></html>';
  }

  async function loadVersionHtmlForPane(docId, key, liveSnapshot = null) {
    if (String(key) === 'current') {
      return buildLiveDraftStandaloneHtml(liveSnapshot, false);
    }
    const loaded = await api('/documents/' + encodeURIComponent(docId) + '/versions/' + encodeURIComponent(key));
    return loaded.html;
  }

  async function fetchVersionDiff(docId, fromKey, toKey, liveSnapshot = null) {
    const usesCurrent = String(fromKey) === 'current' || String(toKey) === 'current';
    if (usesCurrent && liveSnapshot && typeof liveSnapshot.html === 'string' && liveSnapshot.html.trim()) {
      return api('/documents/' + encodeURIComponent(docId) + '/versions/diff', {
        method: 'POST',
        body: JSON.stringify({
          from: String(fromKey),
          to: String(toKey),
          current_rendered_html: liveSnapshot.html,
        }),
      });
    }
    return api(
      '/documents/' + encodeURIComponent(docId) + '/versions/diff?from=' + encodeURIComponent(fromKey) + '&to=' + encodeURIComponent(toKey),
    );
  }

  async function renderSideBySideComparison(fromKey, toKey) {
    if (!current || fromKey == null || toKey == null || !versionSideBySideEl) {
      return;
    }
    const hasMounts = Boolean((versionPaneFromMountEl || versionPaneFromEl) && (versionPaneToMountEl || versionPaneToEl));
    if (!hasMounts) return;
    const seq = ++versionRenderSeq;
    const docId = current.id;
    versionChangeBarOpen = false;
    try {
      const usesCurrent = String(fromKey) === 'current' || String(toKey) === 'current';
      const liveSnapshot = usesCurrent ? await captureLiveDraftSnapshot() : null;
      if (seq !== versionRenderSeq || !current || current.id !== docId) return;
      const needDiff = !versionTimelineState.diff
        || String(versionTimelineState.compareFrom) !== String(fromKey)
        || String(versionTimelineState.compareTo) !== String(toKey)
        || Boolean(liveSnapshot);
      const [fromHtml, toHtml, diff] = await Promise.all([
        loadVersionHtmlForPane(docId, fromKey, liveSnapshot),
        loadVersionHtmlForPane(docId, toKey, liveSnapshot),
        needDiff
          ? fetchVersionDiff(docId, fromKey, toKey, liveSnapshot)
          : Promise.resolve(versionTimelineState.diff),
      ]);
      if (seq !== versionRenderSeq || !current || current.id !== docId) return;
      const changes = Array.isArray(diff?.changes) ? diff.changes : [];
      versionTimelineState = {
        ...versionTimelineState,
        sideBySide: true,
        diff,
        diffIndex: needDiff ? 0 : versionTimelineState.diffIndex,
        selectedChange: needDiff ? (changes[0] || null) : versionTimelineState.selectedChange,
        error: null,
      };
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      if (inlineSession) inlineSession.ready = false;
      if (typeof postInlineEnabled === 'function') postInlineEnabled(false);
      if (versionPaneFromLabelEl) versionPaneFromLabelEl.textContent = VersionTimelineState.formatNodeLabel(fromKey, t);
      if (versionPaneToLabelEl) versionPaneToLabelEl.textContent = VersionTimelineState.formatNodeLabel(toKey, t);
      if (canvasEl) {
        invalidateVersionCanvasCache();
        canvasEl.dataset.versionView = 'compare-side-by-side';
        canvasEl.hidden = true;
      }
      versionPaneFromEl = ensureSideBySideFrame(versionPaneFromMountEl, versionPaneFromEl, 'version-pane-from');
      versionPaneToEl = ensureSideBySideFrame(versionPaneToMountEl, versionPaneToEl, 'version-pane-to');
      versionSideBySideEl.hidden = false;
      versionPaneFromEl.srcdoc = wrapSideBySideHtml(fromHtml, 'from');
      versionPaneToEl.srcdoc = wrapSideBySideHtml(toHtml, 'to');
      renderVersionTimeline();
    } catch (error) {
      if (seq !== versionRenderSeq) return;
      versionTimelineState = { ...versionTimelineState, sideBySide: false, error: error.message };
      hideSideBySidePanes();
      renderVersionTimeline();
      status(error.message, true);
    }
  }

  function handleToggleSideBySide() {
    if (versionTimelineState.mode !== 'compare' || !isSideBySideViewport()) return;
    const hasMounts = Boolean((versionPaneFromMountEl || versionPaneFromEl) && (versionPaneToMountEl || versionPaneToEl));
    if (!versionSideBySideEl || !hasMounts) return;
    const nextSide = !versionTimelineState.sideBySide;
    versionChangeBarOpen = false;
    versionTimelineState = { ...versionTimelineState, sideBySide: nextSide };
    if (nextSide) {
      void renderSideBySideComparison(versionTimelineState.compareFrom, versionTimelineState.compareTo);
    } else {
      hideSideBySidePanes();
      if (canvasEl && canvasEl.dataset && canvasEl.dataset.versionView === 'compare' && versionTimelineState.diff) {
        canvasEl.hidden = false;
        renderVersionTimeline();
      } else {
        void renderVersionDiff(versionTimelineState.compareFrom, versionTimelineState.compareTo);
      }
    }
  }

  function targetDiffChangeInChat(intent) {
    if (!current || versionTimelineState.timeline?.immutable || !versionTimelineState.selectedChange) return;
    const prompt = VersionTimelineState.buildDiffChangePrompt(
      versionTimelineState,
      versionTimelineState.selectedChange,
      intent,
      t,
    );
    if (!document.body?.classList?.contains('chat-open') && typeof headerHooks?.chatToggle === 'function') {
      if (window.matchMedia && window.matchMedia('(max-width: 760px)').matches) {
        headerHooks.chatToggle();
      }
    }
    const composerEl = el('chatinput');
    if (composerEl) {
      if (typeof composerEl.replaceChildren === 'function' && typeof document.createTextNode === 'function') {
        composerEl.replaceChildren(document.createTextNode(prompt));
      } else {
        composerEl.textContent = prompt;
      }
      if (composerEl.tagName === 'TEXTAREA' || composerEl.tagName === 'INPUT') {
        composerEl.value = prompt;
      }
      try {
        if (typeof Event === 'function' && typeof composerEl.dispatchEvent === 'function') {
          composerEl.dispatchEvent(new Event('input', { bubbles: true }));
        }
      } catch (_) {}
      if (typeof composerEl.focus === 'function') composerEl.focus();
    }
  }

  async function renderHistoricalVersion(node) {
    if (!current || !node) return;
    const seq = ++versionRenderSeq;
    const docId = current.id;
    versionChangeBarOpen = false;
    hideSideBySidePanes();
    if (!node.previewable) {
      renderVersionTimeline();
      return;
    }
    try {
      await captureLiveDraftSnapshot();
      const loaded = await api('/documents/' + encodeURIComponent(docId) + '/versions/' + encodeURIComponent(node.version));
      if (seq !== versionRenderSeq || !current || current.id !== docId) return;
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      if (inlineSession) {
        inlineSession.ready = false;
      }
      if (typeof postInlineEnabled === 'function') postInlineEnabled(false);
      invalidateVersionCanvasCache();
      canvasEl.dataset.versionView = 'preview';
      canvasEl.onload = () => {
        if (typeof postInlineEnabled === 'function') postInlineEnabled(false);
      };
      applyCanvasSandbox(true);
      canvasEl.srcdoc = wrapReadOnlyVersionHtml(loaded.html);
      renderVersionTimeline();
    } catch (error) {
      if (seq !== versionRenderSeq) return;
      versionTimelineState = { ...versionTimelineState, error: error.message };
      renderVersionTimeline();
      status(error.message, true);
    }
  }

  async function renderVersionDiff(fromKey, toKey) {
    if (!current || fromKey == null || toKey == null) return;
    const seq = ++versionRenderSeq;
    const docId = current.id;
    versionChangeBarOpen = false;
    hideSideBySidePanes();
    try {
      const usesCurrent = String(fromKey) === 'current' || String(toKey) === 'current';
      const liveSnapshot = usesCurrent ? await captureLiveDraftSnapshot() : null;
      const diff = await fetchVersionDiff(docId, fromKey, toKey, liveSnapshot);
      if (seq !== versionRenderSeq || !current || current.id !== docId) return;
      const changes = Array.isArray(diff?.changes) ? diff.changes : [];
      versionTimelineState = {
        ...versionTimelineState,
        sideBySide: false,
        diff,
        diffIndex: 0,
        selectedChange: changes[0] || null,
        error: null,
      };
      if (typeof closeDocumentCommentOverlay === 'function') void closeDocumentCommentOverlay({ detach: true });
      if (inlineSession) inlineSession.ready = false;
      invalidateVersionCanvasCache();
      canvasEl.dataset.versionView = 'compare';
      canvasEl.onload = () => {
        const firstId = diffFocusIdForIndex(diff, 0);
        if (firstId != null) postDiffFocus(firstId);
      };
      applyCanvasSandbox(true);
      canvasEl.srcdoc = wrapDiffHtml(diff.rendered_diff_html);
      renderVersionTimeline();
    } catch (error) {
      if (seq !== versionRenderSeq) return;
      versionTimelineState = { ...versionTimelineState, error: error.message };
      renderVersionTimeline();
      status(error.message, true);
    }
  }

  function buildProofModel(milestone) {
    if (!milestone || !versionTimelineState.proofOpen || milestone.kind !== 'version') return null;
    const label = VersionTimelineState.formatNodeLabel(milestone.key, t);
    const signer = milestone.ownNode
      ? t('versionTimeline.proofYou')
      : (milestone.authorLabel || (milestone.author ? milestone.author.slice(0, 12) + '…' : '—'));
    const peerNames = (milestone.shares?.peers || []).map((p) => p.label || p.peer?.slice(0, 10)).filter(Boolean);
    const shareParts = [];
    if (peerNames.length) shareParts.push(peerNames.join(', '));
    else if (milestone.shares?.peer_count) shareParts.push(t('versionTimeline.sharedCount', { count: milestone.shares.peer_count }));
    if (milestone.shares?.download_count) shareParts.push(t('versionTimeline.download') + ': ' + milestone.shares.download_count);
    if (milestone.shares?.email_count) shareParts.push(t('header.email') + ': ' + milestone.shares.email_count);

    const facts = [
      { label: t('versionTimeline.proofSignedBy'), value: signer },
      { label: t('versionTimeline.proofRecorded'), value: formatVersionTimestamp(milestone.timestamp) || '—' },
      { label: t('versionTimeline.proofAlgorithm'), value: milestone.proofStrength ? (milestone.proofAlgorithm + ' (' + milestone.proofStrength + ')') : (milestone.proofAlgorithm || '—') },
      ...(milestone.contentHash ? [{ label: t('versionTimeline.proofHash'), value: milestone.contentHash, code: true }] : []),
      ...(milestone.pqFingerprint ? [{ label: t('versionTimeline.proofPq'), value: milestone.pqFingerprint, code: true }] : []),
      { label: t('versionTimeline.proofShares'), value: shareParts.length ? shareParts.join(' · ') : t('versionTimeline.proofNoShares') },
    ];
    return {
      title: t('versionTimeline.proofTitle', { label }),
      closeLabel: t('versionTimeline.closeProof'),
      facts,
      onClose: () => {
        versionTimelineState = { ...versionTimelineState, proofOpen: false };
        renderVersionTimeline();
      },
    };
  }

  function clearVersionPopover() {
    if (versionPopoverHideTimer) {
      clearTimeout(versionPopoverHideTimer);
      versionPopoverHideTimer = null;
    }
    if (versionPopoverEl) {
      if (versionPopoverEl.parentNode && typeof versionPopoverEl.parentNode.removeChild === 'function') {
        versionPopoverEl.parentNode.removeChild(versionPopoverEl);
      } else if (typeof versionPopoverEl.remove === 'function') {
        versionPopoverEl.remove();
      }
      versionPopoverEl = null;
    }
    if (versionPopoverAnchor && versionPopoverAnchor.classList) {
      versionPopoverAnchor.classList.remove('is-popover-open');
    }
    versionPopoverKey = null;
    versionPopoverAnchor = null;
  }

  function scheduleCloseVersionPopover() {
    versionPopoverSuppressKey = null;
    if (versionPopoverHideTimer) clearTimeout(versionPopoverHideTimer);
    versionPopoverHideTimer = setTimeout(() => {
      clearVersionPopover();
    }, 140);
  }

  function positionVersionPopover(cardEl, anchorEl) {
    if (!cardEl || !anchorEl || typeof anchorEl.getBoundingClientRect !== 'function') return;
    const rect = anchorEl.getBoundingClientRect();
    const containerEl = el('version-timeline');
    const containerRect = containerEl && typeof containerEl.getBoundingClientRect === 'function'
      ? containerEl.getBoundingClientRect()
      : null;
    const width = 256;
    const margin = 8;
    const caretSize = 8;
    const vw = typeof window !== 'undefined' && Number(window.innerWidth) > 0 ? window.innerWidth : 1280;
    const dotCenterX = rect.left + rect.width / 2;
    const left = Math.max(margin, Math.min(vw - width - margin, dotCenterX - width / 2));
    const anchorBottom = containerRect ? Math.max(rect.bottom, containerRect.bottom) : rect.bottom;
    const top = Math.max(margin, anchorBottom + 10);
    cardEl.style.left = Math.round(left) + 'px';
    cardEl.style.top = Math.round(top) + 'px';
    const caretEl = typeof cardEl.querySelector === 'function'
      ? cardEl.querySelector('.version-timeline__popover-caret')
      : null;
    if (caretEl && caretEl.style) {
      const caretLeft = Math.max(14, Math.min(width - 14 - caretSize * 2, dotCenterX - left - caretSize));
      caretEl.style.left = Math.round(caretLeft) + 'px';
    }
  }

  function mountVersionPopover(milestone, previewHtml, loading = false) {
    if (!versionTimelineHost || !current || !versionTimelineState.open || !milestone) return;
    if (versionPopoverEl) {
      if (versionPopoverEl.parentNode && typeof versionPopoverEl.parentNode.removeChild === 'function') {
        versionPopoverEl.parentNode.removeChild(versionPopoverEl);
      } else if (typeof versionPopoverEl.remove === 'function') {
        versionPopoverEl.remove();
      }
      versionPopoverEl = null;
    }
    const comparableCount = (versionTimelineState.nodes || []).filter((n) => n.comparable).length;
    const statusLabel = milestone.artifactStatus === 'absent'
      ? t('versionTimeline.absentBadge')
      : (milestone.artifactStatus === 'corrupt' ? t('versionTimeline.corruptBadge') : '');
    const cardEl = Signal.versionTimeline.previewCard({
      document,
      key: milestone.key,
      title: VersionTimelineState.formatNodeLabel(milestone.key, t),
      timestamp: milestone.kind === 'working_draft' ? t('versionTimeline.unsavedBadge') : formatVersionTimestamp(milestone.timestamp),
      meta: formatShareMeta(milestone) || milestone.artifactDetail || undefined,
      status: milestone.artifactStatus,
      statusLabel,
      loading,
      loadingText: t('versionTimeline.loading'),
      previewHtml,
      previewLabel: t('versionTimeline.previewAction'),
      compareLabel: t('versionTimeline.compare'),
      proofLabel: t('versionTimeline.proofAction'),
      onPreview: milestone.previewable && milestone.key !== versionTimelineState.selectedKey
        ? () => { clearVersionPopover(); handleSelectVersionNode(milestone.key); }
        : (milestone.previewable ? () => { clearVersionPopover(); handleSelectVersionNode(milestone.key); } : undefined),
      onCompare: milestone.comparable && comparableCount >= 2
        ? () => { clearVersionPopover(); compareWithNode(milestone.key); }
        : undefined,
      onProof: milestone.kind === 'version'
        ? () => { clearVersionPopover(); openProofForNode(milestone.key); }
        : undefined,
      onMouseEnter: () => {
        if (versionPopoverHideTimer) {
          clearTimeout(versionPopoverHideTimer);
          versionPopoverHideTimer = null;
        }
      },
      onMouseLeave: () => scheduleCloseVersionPopover(),
    });
    positionVersionPopover(cardEl, versionPopoverAnchor);
    versionTimelineHost.appendChild(cardEl);
    versionPopoverEl = cardEl;
  }

  function openVersionPopover(key, anchorEl, fromFocus = false) {
    if (!current || !versionTimelineState.open) return;
    if (versionPopoverSuppressKey === String(key)) return;
    if (fromFocus && anchorEl && typeof anchorEl.matches === 'function') {
      try { if (!anchorEl.matches(':focus-visible')) return; } catch (_) {}
    }
    const milestone = (versionTimelineState.nodes || []).find((n) => n.key === String(key));
    if (!milestone) return;
    if (versionPopoverHideTimer) {
      clearTimeout(versionPopoverHideTimer);
      versionPopoverHideTimer = null;
    }
    if (versionPopoverAnchor && versionPopoverAnchor !== anchorEl && versionPopoverAnchor.classList) {
      versionPopoverAnchor.classList.remove('is-popover-open');
    }
    versionPopoverKey = String(key);
    versionPopoverAnchor = anchorEl;
    if (anchorEl && anchorEl.classList) {
      anchorEl.classList.add('is-popover-open');
    }
    if (!milestone.previewable) {
      mountVersionPopover(milestone, null, false);
      return;
    }
    if (milestone.kind === 'working_draft') {
      const readySnap = cachedLiveSnapshot && cachedLiveSnapshot.docId === current.id && cachedLiveSnapshot.body === (currentBody || '')
        ? cachedLiveSnapshot
        : null;
      mountVersionPopover(milestone, wrapThumbnailHtml(buildLiveDraftStandaloneHtml(readySnap, Boolean(readySnap))), false);
      if (!readySnap && !isVersionViewActive()) {
        const docId = current.id;
        void captureLiveDraftSnapshot().then((snap) => {
          if (snap && current && current.id === docId && versionTimelineState.open && versionPopoverKey === String(key)) {
            mountVersionPopover(milestone, wrapThumbnailHtml(buildLiveDraftStandaloneHtml(snap, true)), false);
          }
        });
      }
      return;
    }
    const cacheKey = current.id + ':' + milestone.key;
    if (versionThumbnailCache.has(cacheKey)) {
      mountVersionPopover(milestone, versionThumbnailCache.get(cacheKey), false);
      return;
    }
    mountVersionPopover(milestone, null, true);
    const docId = current.id;
    void api('/documents/' + encodeURIComponent(docId) + '/versions/' + encodeURIComponent(milestone.version))
      .then((loaded) => {
        const html = wrapThumbnailHtml(loaded.html);
        versionThumbnailCache.set(cacheKey, html);
        if (current && current.id === docId && versionTimelineState.open && versionPopoverKey === String(key)) {
          mountVersionPopover(milestone, html, false);
        }
      })
      .catch(() => {
        if (current && current.id === docId && versionTimelineState.open && versionPopoverKey === String(key)) {
          mountVersionPopover(milestone, null, false);
        }
      });
  }

  function compareWithNode(key) {
    const nodes = versionTimelineState.nodes || [];
    const comparable = nodes.filter((n) => n.comparable);
    if (comparable.length < 2) return;
    const clicked = comparable.find((n) => n.key === String(key));
    if (!clicked) return;
    const hasDraft = comparable.find((n) => n.kind === 'working_draft');
    const latest = comparable[comparable.length - 1];
    let other = clicked.key !== latest.key ? (hasDraft || latest) : comparable[comparable.length - 2];
    if (!other || other.key === clicked.key) return;
    const clickedIdx = nodes.findIndex((n) => n.key === clicked.key);
    const otherIdx = nodes.findIndex((n) => n.key === other.key);
    const fromKey = clickedIdx <= otherIdx ? clicked.key : other.key;
    const toKey = clickedIdx <= otherIdx ? other.key : clicked.key;
    versionTimelineState = {
      ...versionTimelineState,
      mode: 'compare',
      compareFrom: fromKey,
      compareTo: toKey,
      comparePicking: false,
      selectedKey: fromKey,
      proofOpen: false,
      diffIndex: 0,
      selectedChange: null,
    };
    void renderVersionDiff(fromKey, toKey);
  }

  function openProofForNode(key) {
    const milestone = (versionTimelineState.nodes || []).find((n) => n.key === String(key) && n.kind === 'version');
    if (!milestone) return;
    versionChangeBarOpen = false;
    hideSideBySidePanes();
    versionTimelineState = {
      ...versionTimelineState,
      mode: 'preview',
      selectedKey: milestone.key,
      compareFrom: null,
      compareTo: null,
      comparePicking: false,
      sideBySide: false,
      proofOpen: true,
      diff: null,
      diffIndex: 0,
      selectedChange: null,
    };
    if (milestone.previewable) {
      void renderHistoricalVersion(milestone);
    } else {
      renderVersionTimeline();
    }
  }

  function renderVersionTimeline(anchorNewest = false) {
    if (!versionTimelineHost) return;
    if (!current || !versionTimelineState.open) {
      clearVersionPopover();
      versionTimelineHost.hidden = true;
      versionTimelineHost.replaceChildren();
      return;
    }

    const st = versionTimelineState;
    const nodes = st.nodes || [];
    const selected = selectedVersionNode();
    let rangeStartIdx = -1;
    let rangeEndIdx = -1;
    if (st.mode === 'compare') {
      const iFrom = nodes.findIndex((n) => n.key === st.compareFrom);
      const iTo = nodes.findIndex((n) => n.key === st.compareTo);
      if (iFrom >= 0 && iTo >= 0) {
        rangeStartIdx = Math.min(iFrom, iTo);
        rangeEndIdx = Math.max(iFrom, iTo);
      }
    } else if (st.mode === 'preview' && st.selectedKey != null && nodes.length > 1) {
      const iSel = nodes.findIndex((n) => n.key === st.selectedKey);
      if (iSel >= 0 && iSel < nodes.length - 1) {
        rangeStartIdx = iSel;
        rangeEndIdx = nodes.length - 1;
      }
    }

    const uiNodes = nodes.map((n, idx) => {
      const compareRole = st.mode === 'compare'
        ? (st.compareFrom === n.key ? 'from' : (st.compareTo === n.key ? 'to' : null))
        : null;
      let badge = null;
      if (compareRole === 'from') badge = { text: t('versionTimeline.fromBadge'), variant: 'info' };
      else if (compareRole === 'to') badge = { text: t('versionTimeline.toBadge'), variant: 'info' };
      else if (n.artifactStatus === 'absent') badge = { text: t('versionTimeline.absentBadge'), variant: 'caution' };
      else if (n.artifactStatus === 'corrupt') badge = { text: t('versionTimeline.corruptBadge'), variant: 'error' };
      else if (n.kind === 'working_draft') badge = { text: t('versionTimeline.unsavedBadge'), variant: 'caution' };

      let shortTime = formatShortTime(n.timestamp);
      if (n.artifactStatus === 'absent') shortTime = t('versionTimeline.absentBadge');
      else if (n.artifactStatus === 'corrupt') shortTime = t('versionTimeline.corruptBadge');
      else if (n.kind === 'working_draft') shortTime = t('versionTimeline.unsavedBadge');

      const tooltipParts = [VersionTimelineState.formatNodeLabel(n.key, t)];
      if (n.timestamp) tooltipParts.push(formatVersionTimestamp(n.timestamp));
      if (formatShareMeta(n)) tooltipParts.push(formatShareMeta(n));
      if (n.artifactDetail) tooltipParts.push(n.artifactDetail);

      return {
        key: n.key,
        shortTitle: formatShortTitle(n),
        shortTime,
        isDraft: n.kind === 'working_draft',
        title: VersionTimelineState.formatNodeLabel(n.key, t),
        timestamp: n.kind === 'working_draft' ? '' : formatVersionTimestamp(n.timestamp),
        meta: formatShareMeta(n),
        badge,
        status: n.artifactStatus,
        handoverBoundary: n.handoverBoundary ? { label: t('versionTimeline.handover') } : null,
        selected: st.selectedKey === n.key,
        compareRole,
        rangeLeft: rangeStartIdx >= 0 && idx > rangeStartIdx && idx <= rangeEndIdx,
        rangeRight: rangeStartIdx >= 0 && idx >= rangeStartIdx && idx < rangeEndIdx,
        tooltip: tooltipParts.join(' · '),
      };
    });

    let bar = null;
    let selectedChangeBar = null;
    if (st.mode === 'compare') {
      const changes = Array.isArray(st.diff?.changes) ? st.diff.changes : [];
      const fromLabel = VersionTimelineState.formatNodeLabel(st.compareFrom, t);
      const toLabel = VersionTimelineState.formatNodeLabel(st.compareTo, t);
      const counterText = changes.length
        ? t('versionTimeline.changesCounter', { current: st.diffIndex + 1, total: changes.length })
        : t('versionTimeline.noChanges');
      const wide = isSideBySideViewport();
      bar = {
        readOnly: true,
        readOnlyText: t('versionTimeline.readOnly'),
        badgeVariant: 'info',
        summaryText: t('versionTimeline.comparingSummary', { from: fromLabel, to: toLabel }),
        diff: {
          counterText,
          canPrev: changes.length > 0 && st.diffIndex > 0,
          canNext: changes.length > 0 && st.diffIndex < changes.length - 1,
          onPrev: () => stepDiffChange(-1),
          onNext: () => stepDiffChange(1),
          sideBySideAvailable: wide,
          sideBySide: Boolean(st.sideBySide),
          sideBySideLabel: t('versionTimeline.sideBySide'),
          onToggleSideBySide: () => handleToggleSideBySide(),
        },
        actions: {
          ...(!st.timeline?.immutable ? {
            explain: {
              label: t('versionTimeline.explainChanges'),
              onClick: () => explainCurrentComparison(),
            },
          } : {}),
          ...(!st.timeline?.immutable ? {
            returnToCurrent: {
              label: t('versionTimeline.returnToCurrent'),
              onClick: () => returnToWorkingDraft(),
            },
          } : {}),
        },
      };
      if (versionChangeBarOpen && st.selectedChange && !st.sideBySide && !st.timeline?.immutable) {
        selectedChangeBar = {
          summary: VersionTimelineState.sanitizePlainText(st.selectedChange.summary || st.selectedChange.kind || ''),
          askLabel: t('versionTimeline.askAboutChange'),
          bringBackLabel: t('versionTimeline.bringBackOldVersion'),
          closeLabel: t('versionTimeline.close'),
          onAsk: () => targetDiffChangeInChat('ask'),
          onBringBack: () => targetDiffChangeInChat('bring_back'),
          onClose: () => {
            versionChangeBarOpen = false;
            renderVersionTimeline();
          },
        };
      }
    } else if (st.mode === 'preview' && selected && selected.kind === 'version') {
      const label = VersionTimelineState.formatNodeLabel(selected.key, t);
      const intact = selected.previewable;
      const unavailableMessage = selected.artifactStatus === 'absent'
        ? t('versionTimeline.unavailableAbsent')
        : (selected.artifactStatus === 'corrupt' ? t('versionTimeline.unavailableCorrupt') : null);
      const latestIsThis = st.timeline?.immutable && st.nodes.length && st.nodes[st.nodes.length - 1].key === selected.key;
      bar = {
        readOnly: true,
        readOnlyText: t('versionTimeline.readOnly'),
        badgeVariant: intact ? 'info' : 'error',
        summaryText: st.timeline?.immutable
          ? t('versionTimeline.viewingReceivedSummary', { label })
          : t('versionTimeline.viewingSummary', { label }),
        unavailableMessage,
        actions: {
          ...(!st.timeline?.immutable && intact ? {
            explain: {
              label: t('versionTimeline.explainChanges'),
              onClick: () => explainCurrentComparison(),
            },
          } : {}),
          proof: {
            label: t('versionTimeline.inspectProof'),
            active: st.proofOpen,
            disabled: false,
            onClick: () => {
              versionTimelineState = { ...versionTimelineState, proofOpen: !versionTimelineState.proofOpen };
              renderVersionTimeline();
            },
          },
          download: {
            label: t('versionTimeline.download'),
            disabled: !selected.deliverable,
            onClick: () => downloadHistoricalVersion(selected),
          },
          share: {
            label: t('versionTimeline.share'),
            disabled: !selected.deliverable,
            onClick: () => shareHistoricalVersion(selected),
          },
          ...(!st.timeline?.immutable || !latestIsThis ? {
            returnToCurrent: {
              label: t('versionTimeline.returnToCurrent'),
              onClick: () => returnToWorkingDraft(),
            },
          } : {}),
        },
      };
    }

    const comparableCount = (st.nodes || []).filter((n) => n.comparable).length;
    const node = Signal.versionTimeline({
      document,
      open: true,
      nodes: uiNodes,
      loading: st.loading,
      error: st.error,
      immutable: Boolean(st.timeline?.immutable),
      compareActive: st.mode === 'compare',
      canCompare: comparableCount >= 2,
      canStepOlder: VersionTimelineState.canStepOlder(st),
      canStepNewer: VersionTimelineState.canStepNewer(st),
      labels: {
        region: t('versionTimeline.region'),
        older: t('versionTimeline.older'),
        newer: t('versionTimeline.newer'),
        compare: t('versionTimeline.compare'),
        close: t('versionTimeline.close'),
        prevChange: t('versionTimeline.prevChange'),
        nextChange: t('versionTimeline.nextChange'),
        readOnly: t('versionTimeline.readOnly'),
        handover: t('versionTimeline.handover'),
      },
      loadingText: t('versionTimeline.loading'),
      emptyText: t('versionTimeline.empty'),
      bar,
      selectedChange: selectedChangeBar,
      proof: buildProofModel(selected),
      onSelectNode: (key) => handleSelectVersionNode(key),
      onHoverNode: (key, anchorEl, fromFocus) => openVersionPopover(key, anchorEl, fromFocus),
      onLeaveNode: () => scheduleCloseVersionPopover(),
      onStepOlder: () => handleStepVersion('older'),
      onStepNewer: () => handleStepVersion('newer'),
      onToggleCompare: () => handleToggleCompare(),
      onClose: () => closeVersionTimelinePanel(),
    });

    versionTimelineHost.hidden = false;
    versionTimelineHost.replaceChildren(node);
    if (versionPopoverEl && versionPopoverAnchor) {
      positionVersionPopover(versionPopoverEl, versionPopoverAnchor);
    }
    if (anchorNewest) {
      Signal.versionTimeline.anchorRight(node);
    }
  }

  function handleSelectVersionNode(key) {
    versionPopoverSuppressKey = String(key);
    clearVersionPopover();
    const next = VersionTimelineState.selectNode(versionTimelineState, key);
    versionTimelineState = next;
    if (next.mode === 'compare') {
      if (next.sideBySide && isSideBySideViewport()) {
        void renderSideBySideComparison(next.compareFrom, next.compareTo);
      } else {
        void renderVersionDiff(next.compareFrom, next.compareTo);
      }
      return;
    }
    if (next.mode === 'live') {
      returnToWorkingDraft();
      return;
    }
    const target = selectedVersionNode();
    if (target) {
      if (target.previewable) {
        void renderHistoricalVersion(target);
      } else {
        versionChangeBarOpen = false;
        hideSideBySidePanes();
        renderVersionTimeline();
      }
    }
  }

  function handleStepVersion(direction) {
    clearVersionPopover();
    const next = VersionTimelineState.stepSelection(versionTimelineState, direction);
    versionTimelineState = next;
    if (next.mode === 'live') {
      returnToWorkingDraft();
      return;
    }
    const target = selectedVersionNode();
    if (target && target.previewable) {
      void renderHistoricalVersion(target);
    } else {
      versionChangeBarOpen = false;
      hideSideBySidePanes();
      renderVersionTimeline();
    }
  }

  function handleToggleCompare() {
    clearVersionPopover();
    const next = VersionTimelineState.enterCompare(versionTimelineState);
    versionTimelineState = next;
    if (next.mode === 'compare') {
      void renderVersionDiff(next.compareFrom, next.compareTo);
    } else if (next.mode === 'live') {
      returnToWorkingDraft();
    } else {
      const target = selectedVersionNode();
      if (target && target.previewable) void renderHistoricalVersion(target);
      else {
        versionChangeBarOpen = false;
        hideSideBySidePanes();
        renderVersionTimeline();
      }
    }
  }

  function returnToWorkingDraft() {
    clearVersionPopover();
    versionRenderSeq += 1;
    versionChangeBarOpen = false;
    cachedLiveSnapshot = null;
    hideSideBySidePanes();
    versionTimelineState = VersionTimelineState.returnToCurrent(versionTimelineState);
    invalidateVersionCanvasCache();
    delete canvasEl.dataset.versionView;
    if (current && current.immutable && typeof renderReceivedCanvas === 'function') {
      const target = selectedVersionNode();
      if (target && target.previewable) {
        void renderHistoricalVersion(target);
        return;
      }
      renderReceivedCanvas(current.source_html);
    } else if (current) {
      renderCanvas(false);
    }
    renderVersionTimeline();
  }

  function closeVersionTimelinePanel() {
    clearVersionPopover();
    versionRenderSeq += 1;
    versionChangeBarOpen = false;
    cachedLiveSnapshot = null;
    hideSideBySidePanes();
    const wasVersionView = isVersionViewActive() || Boolean(canvasEl && canvasEl.dataset && canvasEl.dataset.versionView);
    if (wasVersionView) {
      versionTimelineState = VersionTimelineState.closeTimeline(
        VersionTimelineState.returnToCurrent(versionTimelineState),
      );
      invalidateVersionCanvasCache();
      if (canvasEl && canvasEl.dataset) delete canvasEl.dataset.versionView;
      if (current && current.immutable && typeof renderReceivedCanvas === 'function') {
        renderReceivedCanvas(current.source_html);
      } else if (current) {
        renderCanvas(false);
      }
    } else {
      versionTimelineState = VersionTimelineState.closeTimeline(versionTimelineState);
    }
    renderVersionTimeline();
    syncVersionBadgeAttributes();
    if (typeof refreshDocumentVersion === 'function') {
      void refreshDocumentVersion().catch(() => {});
    }
  }

  function resetVersionTimeline() {
    clearVersionPopover();
    versionThumbnailCache.clear();
    versionRenderSeq += 1;
    versionChangeBarOpen = false;
    cachedLiveSnapshot = null;
    hideSideBySidePanes();
    versionTimelineState = VersionTimelineState.createInitialState();
    invalidateVersionCanvasCache();
    if (canvasEl && canvasEl.dataset) delete canvasEl.dataset.versionView;
    renderVersionTimeline();
  }

  async function toggleVersionTimeline() {
    if (!current) return;
    if (versionTimelineState.open) {
      closeVersionTimelinePanel();
      return;
    }
    const docId = current.id;
    versionTimelineState = {
      ...versionTimelineState,
      open: true,
      loading: true,
      error: null,
    };
    renderVersionTimeline();
    try {
      const data = await api('/documents/' + encodeURIComponent(docId) + '/versions');
      if (!current || current.id !== docId) return;
      versionTimelineState = VersionTimelineState.openTimeline(versionTimelineState, data);
      renderVersionTimeline(true);
    } catch (error) {
      if (!current || current.id !== docId) return;
      versionTimelineState = { ...versionTimelineState, loading: false, error: error.message };
      renderVersionTimeline();
      status(error.message, true);
    }
    syncVersionBadgeAttributes();
    if (typeof refreshDocumentVersion === 'function') {
      void refreshDocumentVersion().catch(() => {});
    }
  }

  async function downloadHistoricalVersion(node) {
    if (!current || !node || !node.deliverable) return;
    if (typeof downloadExactPublication !== 'function') return;
    await downloadExactPublication({ publication_index: node.index, version: node.version });
  }

  async function shareHistoricalVersion(node) {
    if (!current || !node || !node.deliverable) return;
    if (typeof openSendRecipientDialog !== 'function') return;
    await openSendRecipientDialog('send', { publication_index: node.index, version: node.version });
  }

  async function explainCurrentComparison() {
    if (!current || versionTimelineState.timeline?.immutable) return;
    const prompt = VersionTimelineState.buildExplainChangesPrompt(versionTimelineState, t);
    if (!document.body.classList.contains('chat-open') && typeof headerHooks?.chatToggle === 'function') {
      if (window.matchMedia && window.matchMedia('(max-width: 760px)').matches) {
        headerHooks.chatToggle();
      }
    }
    if (typeof sendChat === 'function') {
      await sendChat(prompt);
    }
  }

  function badgeEligibleForTimeline() {
    return Boolean(
      current && (
        Boolean(current.immutable)
        || (typeof publicationVersion === 'function' && Number.isInteger(publicationVersion(currentPublication)))
      ),
    );
  }

  function syncVersionBadgeAttributes(headerRoot) {
    const root = headerRoot || document;
    if (!root || typeof root.querySelector !== 'function') return;
    const badges = [
      root.querySelector('.workspace-switcher__version .badge'),
      root.querySelector('#document-version'),
    ].filter(Boolean);
    const eligible = badgeEligibleForTimeline();
    for (const badgeEl of badges) {
      if (!eligible) {
        badgeEl.removeAttribute('role');
        badgeEl.removeAttribute('tabindex');
        badgeEl.removeAttribute('aria-controls');
        badgeEl.removeAttribute('aria-expanded');
        badgeEl.removeAttribute('data-action-tooltip');
        badgeEl.classList?.remove('version-badge-toggle');
        delete badgeEl.dataset.versionTimelineToggle;
        continue;
      }
      badgeEl.setAttribute('role', 'button');
      badgeEl.setAttribute('tabindex', '0');
      badgeEl.setAttribute('aria-controls', 'version-timeline');
      badgeEl.setAttribute('aria-expanded', String(isVersionTimelineOpen()));
      badgeEl.setAttribute('data-action-tooltip', t('versionTimeline.region'));
      badgeEl.classList?.add('version-badge-toggle');
      badgeEl.dataset.versionTimelineToggle = 'true';
    }
  }

  function bindVersionBadgeToggle(headerRoot) {
    if (!headerRoot) return;
    if (!headerRoot.dataset?.versionTimelineDelegated && typeof headerRoot.addEventListener === 'function') {
      if (headerRoot.dataset) headerRoot.dataset.versionTimelineDelegated = 'true';
      headerRoot.addEventListener('click', (event) => {
        const hit = event?.target?.closest ? event.target.closest('.workspace-switcher__version .badge, #document-version') : null;
        if (!hit || !badgeEligibleForTimeline()) return;
        void toggleVersionTimeline();
      });
      headerRoot.addEventListener('keydown', (event) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        const hit = event?.target?.closest ? event.target.closest('.workspace-switcher__version .badge, #document-version') : null;
        if (!hit || !badgeEligibleForTimeline()) return;
        event.preventDefault();
        void toggleVersionTimeline();
      });
    }
    if (typeof MutationObserver === 'function' && typeof headerRoot.querySelector === 'function') {
      const mount = headerRoot.querySelector('.workspace-switcher__version');
      if (mount) {
        versionBadgeObserver?.disconnect();
        versionBadgeObserver = new MutationObserver(() => syncVersionBadgeAttributes(headerRoot));
        versionBadgeObserver.observe(mount, { childList: true });
      }
    }
    syncVersionBadgeAttributes(headerRoot);
    if (typeof queueMicrotask === 'function') {
      queueMicrotask(() => syncVersionBadgeAttributes(headerRoot));
    }
  }

  if (typeof addHeaderEnhancer === 'function') {
    addHeaderEnhancer(bindVersionBadgeToggle);
  }

  window.addEventListener('message', (event) => {
    const data = event.data;
    if (!data || typeof data.type !== 'string') return;
    if (data.type === 'papyrus-sbs-scroll') {
      if (versionPaneFromEl && event.source === versionPaneFromEl.contentWindow && versionPaneToEl && versionPaneToEl.contentWindow) {
        versionPaneToEl.contentWindow.postMessage({ type: 'papyrus-sbs-scroll-to', ratio: data.ratio }, '*');
      } else if (versionPaneToEl && event.source === versionPaneToEl.contentWindow && versionPaneFromEl && versionPaneFromEl.contentWindow) {
        versionPaneFromEl.contentWindow.postMessage({ type: 'papyrus-sbs-scroll-to', ratio: data.ratio }, '*');
      }
      return;
    }
    if (!canvasEl || event.source !== canvasEl.contentWindow) return;
    if (data.type !== 'papyrus-diff-select') return;
    const changes = Array.isArray(versionTimelineState.diff?.changes) ? versionTimelineState.diff.changes : [];
    const idx = changes.findIndex((c) => c.id === data.changeId);
    const chosen = idx >= 0
      ? changes[idx]
      : {
          id: data.changeId,
          kind: data.kind || 'modified',
          target_id: data.targetId || '',
          summary: VersionTimelineState.sanitizePlainText(data.summary || ''),
        };
    versionChangeBarOpen = true;
    versionTimelineState = {
      ...versionTimelineState,
      diffIndex: idx >= 0 ? idx : versionTimelineState.diffIndex,
      selectedChange: chosen,
    };
    renderVersionTimeline();
  });

  if (typeof window.addEventListener === 'function') {
    window.addEventListener('keydown', (event) => {
      if (event.key === 'Escape' && versionPopoverEl) {
        clearVersionPopover();
      }
    });
    window.addEventListener('resize', () => {
      clearVersionPopover();
      if (versionTimelineState.mode === 'compare' && versionTimelineState.sideBySide && !isSideBySideViewport()) {
        versionTimelineState = { ...versionTimelineState, sideBySide: false };
        hideSideBySidePanes();
        if (canvasEl && canvasEl.dataset && canvasEl.dataset.versionView === 'compare' && versionTimelineState.diff) {
          canvasEl.hidden = false;
          renderVersionTimeline();
        } else {
          void renderVersionDiff(versionTimelineState.compareFrom, versionTimelineState.compareTo);
        }
      }
    });
  }
