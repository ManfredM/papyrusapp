// The chat composer's pure parts (REQ-PAP-153, DD-102, DET-PAP-135).
//
// The composer is a rich text field, because a mention has to be one object:
// a mention made of characters is deleted a letter at a time, so it passes
// through states like "@Forward deployed e" — a half-erased title that still
// reads as a reference and no longer names one — and nothing on screen tells it
// apart from prose that happens to begin with an @.
//
// Everything here is a pure function of a node or a string, so the rules that
// decide what the model receives and when the picker opens are testable without
// a browser. The DOM handling that needs one lives in app.js.

(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusMentions = api;
}(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  const MENTION_CLASS = 'mention';
  const SOURCE_ATTR = 'data-source-id';
  const SKILL_CLASS = 'skill-command';
  const SKILL_ATTR = 'data-skill-name';
  /** Elements a browser wraps a new line in while a rich text field is edited. */
  const BLOCKS = ['div', 'p', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6'];
  const BLOCK_WRAPPERS = new Set(['div', 'p', 'li', 'blockquote', 'pre', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6']);
  const RICH_TAGS = new Set([
    'strong', 'b', 'em', 'i', 'del', 's', 'strike', 'u', 'code', 'pre', 'a',
    'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'ul', 'ol', 'li', 'blockquote', 'hr',
    'table', 'thead', 'tbody', 'tfoot', 'tr', 'th', 'td', 'small', 'p',
  ]);

  function normalizeNewlines(text) {
    return String(text == null ? '' : text).replace(/\r\n?|\u2028|\u2029/g, '\n');
  }

  function attr(node, name) {
    if (!node) return '';
    if (typeof node.getAttribute === 'function') return node.getAttribute(name) || '';
    return (node.attributes && node.attributes[name]) || '';
  }

  function rawTextOf(node) {
    if (!node) return '';
    if (node.nodeType === 3) return node.nodeValue ?? node.data ?? '';
    return Array.from(node.childNodes || []).map(rawTextOf).join('');
  }

  function isOnlyBr(node) {
    const kids = Array.from((node && node.childNodes) || []);
    return kids.length === 1 && kids[0].nodeType === 1 && String(kids[0].tagName || '').toLowerCase() === 'br';
  }

  function wrapInline(inner, marker) {
    if (!inner || !/\S/.test(inner)) return inner || '';
    const lead = inner.match(/^\s*/)[0];
    const trail = inner.match(/\s*$/)[0];
    const core = inner.slice(lead.length, inner.length - trail.length);
    return lead + marker + core + marker + trail;
  }

  function isMention(node) {
    return !!node
      && node.nodeType === 1
      && typeof node.getAttribute === 'function'
      && node.getAttribute(SOURCE_ATTR) !== null
      && String(node.className || '').split(/\s+/).includes(MENTION_CLASS);
  }

  function isSkillCommand(node) {
    return !!node
      && node.nodeType === 1
      && typeof node.getAttribute === 'function'
      && node.getAttribute(SKILL_ATTR) !== null
      && String(node.className || '').split(/\s+/).includes(SKILL_CLASS);
  }

  function serializeTable(tableNode) {
    const rows = [];
    const collect = (el) => {
      for (const child of Array.from((el && el.childNodes) || [])) {
        if (child.nodeType !== 1) continue;
        const tag = String(child.tagName || '').toLowerCase();
        if (tag === 'tr') {
          const cells = [];
          for (const cell of Array.from(child.childNodes || [])) {
            if (cell.nodeType !== 1) continue;
            const ctag = String(cell.tagName || '').toLowerCase();
            if (ctag === 'th' || ctag === 'td') {
              const cellText = serializeNodes(Array.from(cell.childNodes || []), { listDepth: 0, inPre: false, inlineOnly: true, ownerTag: ctag })
                .replace(/\n+/g, ' ')
                .replace(/\|/g, '\\|')
                .trim();
              cells.push(cellText);
            }
          }
          if (cells.length) rows.push(cells);
        } else if (tag === 'thead' || tag === 'tbody' || tag === 'tfoot') {
          collect(child);
        }
      }
    };
    collect(tableNode);
    if (!rows.length) return '';
    const cols = rows.reduce((max, row) => Math.max(max, row.length), 0);
    if (!cols) return '';
    const padRow = (row) => {
      const padded = row.slice(0, cols);
      while (padded.length < cols) padded.push('');
      return '| ' + padded.join(' | ') + ' |';
    };
    return [padRow(rows[0]), '| ' + Array.from({ length: cols }, () => '---').join(' | ') + ' |', ...rows.slice(1).map(padRow)].join('\n');
  }

  function serializeList(listNode, listDepth) {
    const ordered = String(listNode.tagName || '').toLowerCase() === 'ol';
    const rawStart = Number.parseInt(attr(listNode, 'start'), 10);
    let num = Number.isSafeInteger(rawStart) && rawStart >= 1 ? rawStart : 1;
    const lines = [];
    const indent = '  '.repeat(listDepth);
    for (const child of Array.from((listNode && listNode.childNodes) || [])) {
      if (child.nodeType !== 1) continue;
      const tag = String(child.tagName || '').toLowerCase();
      if (tag === 'ul' || tag === 'ol') {
        const nested = serializeList(child, listDepth + 1);
        if (nested) lines.push(nested);
        continue;
      }
      if (tag !== 'li') continue;
      const inlineNodes = [];
      const nestedLists = [];
      for (const liChild of Array.from(child.childNodes || [])) {
        if (liChild.nodeType === 1) {
          const ltag = String(liChild.tagName || '').toLowerCase();
          if (ltag === 'ul' || ltag === 'ol') { nestedLists.push(liChild); continue; }
        }
        inlineNodes.push(liChild);
      }
      const itemText = serializeNodes(inlineNodes, { listDepth, inPre: false, inlineOnly: false, ownerTag: 'li' })
        .replace(/^\n+|\n+$/g, '');
      if (!itemText && !nestedLists.length) continue;
      const marker = ordered ? (num++ + '. ') : '- ';
      const itemLines = itemText ? itemText.split('\n') : [''];
      lines.push(indent + marker + itemLines[0]);
      for (let k = 1; k < itemLines.length; k++) {
        lines.push(itemLines[k] ? indent + '  ' + itemLines[k] : '');
      }
      for (const nested of nestedLists) {
        const nestedOut = serializeList(nested, listDepth + 1);
        if (nestedOut) lines.push(nestedOut);
      }
    }
    return lines.join('\n');
  }

  function serializeNodes(nodes, ctx) {
    let out = '';
    let prevEmptyBlock = false;
    let prevParagraphBlock = false;
    const ensureLine = () => {
      if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
    };
    const ensureParaGap = () => {
      if (!out) return;
      if (prevParagraphBlock) {
        if (!out.endsWith('\n')) out += '\n\n';
        else if (!out.endsWith('\n\n')) out += '\n';
      } else {
        ensureLine();
      }
    };
    for (let idx = 0; idx < nodes.length; idx++) {
      const child = nodes[idx];
      if (!child) continue;
      if (isMention(child) || isSkillCommand(child)) {
        out += isSkillCommand(child)
          ? ('/' + child.getAttribute(SKILL_ATTR))
          : (child.textContent || '');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (child.nodeType === 3) {
        out += normalizeNewlines(child.nodeValue ?? child.data ?? '');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (child.nodeType !== 1) continue;
      const tag = String(child.tagName || '').toLowerCase();
      if (tag === 'br') {
        const isTrailingSentinel = idx === nodes.length - 1
          && BLOCK_WRAPPERS.has(ctx.ownerTag || '')
          && out !== '';
        if (!isTrailingSentinel) out += '\n';
        prevParagraphBlock = false;
        continue;
      }
      if (ctx.inPre) {
        out += serializeNodes(Array.from(child.childNodes || []), ctx);
        continue;
      }
      if (tag === 'hr') {
        ensureParaGap();
        out += '---';
        prevEmptyBlock = false;
        prevParagraphBlock = true;
        continue;
      }
      if (/^h[1-6]$/.test(tag)) {
        const text = serializeNodes(Array.from(child.childNodes || []), { ...ctx, inlineOnly: true, ownerTag: tag }).replace(/\n+/g, ' ').trim();
        if (text) {
          ensureParaGap();
          out += '#'.repeat(Number(tag[1])) + ' ' + text;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'pre') {
        const rawCode = normalizeNewlines(rawTextOf(child)).replace(/\n$/, '');
        ensureParaGap();
        const fence = /```/.test(rawCode) ? '````' : '```';
        out += fence + '\n' + rawCode + '\n' + fence;
        prevEmptyBlock = false;
        prevParagraphBlock = true;
        continue;
      }
      if (tag === 'blockquote') {
        const inner = serializeNodes(Array.from(child.childNodes || []), { ...ctx, ownerTag: 'blockquote' }).replace(/^\n+|\n+$/g, '');
        if (inner) {
          ensureParaGap();
          out += inner.split('\n').map(line => (line ? '> ' + line : '>')).join('\n');
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'ul' || tag === 'ol') {
        const listText = serializeList(child, ctx.listDepth);
        if (listText) {
          ensureParaGap();
          out += listText;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'table') {
        const tableText = serializeTable(child);
        if (tableText) {
          ensureParaGap();
          out += tableText;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'p') {
        if (isOnlyBr(child)) {
          if (out) { ensureLine(); prevEmptyBlock = true; }
          prevParagraphBlock = true;
          continue;
        }
        const inner = serializeNodes(Array.from(child.childNodes || []), { ...ctx, ownerTag: 'p' });
        if (inner) {
          ensureParaGap();
          out += inner;
          prevEmptyBlock = false;
          prevParagraphBlock = true;
        }
        continue;
      }
      if (tag === 'div') {
        if (isOnlyBr(child)) {
          if (out) { ensureLine(); prevEmptyBlock = true; }
          prevParagraphBlock = false;
          continue;
        }
        ensureLine();
        const inner = serializeNodes(Array.from(child.childNodes || []), { ...ctx, ownerTag: 'div' });
        out += inner;
        prevEmptyBlock = inner === '';
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'li') {
        ensureLine();
        out += serializeNodes(Array.from(child.childNodes || []), { ...ctx, ownerTag: 'li' });
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'strong' || tag === 'b') {
        const inner = serializeNodes(Array.from(child.childNodes || []), ctx);
        const style = attr(child, 'style');
        if (tag === 'b' && /font-weight\s*:\s*(?:normal|400)\b/i.test(style)) out += inner;
        else out += wrapInline(inner, '**');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'em' || tag === 'i') {
        out += wrapInline(serializeNodes(Array.from(child.childNodes || []), ctx), '*');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'del' || tag === 's' || tag === 'strike') {
        out += wrapInline(serializeNodes(Array.from(child.childNodes || []), ctx), '~~');
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'code') {
        const inner = normalizeNewlines(rawTextOf(child));
        if (inner) {
          if (inner.includes('`')) {
            const padded = /^`|`$/.test(inner) ? ' ' + inner + ' ' : inner;
            out += '``' + padded + '``';
          } else {
            out += '`' + inner + '`';
          }
        }
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'a') {
        const href = attr(child, 'href').trim();
        const label = serializeNodes(Array.from(child.childNodes || []), ctx);
        if (/^(https?:|mailto:)/i.test(href) && label.trim()) {
          out += '[' + label + '](' + href + ')';
        } else {
          out += label;
        }
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'small') {
        const inner = serializeNodes(Array.from(child.childNodes || []), ctx);
        if (inner) out += '<small>' + inner + '</small>';
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      if (tag === 'span') {
        let inner = serializeNodes(Array.from(child.childNodes || []), ctx);
        const style = attr(child, 'style');
        if (/text-decoration(?:-line)?\s*:[^;]*line-through/i.test(style)) inner = wrapInline(inner, '~~');
        if (/font-style\s*:\s*italic\b/i.test(style)) inner = wrapInline(inner, '*');
        if (/font-weight\s*:\s*(?:bold|bolder|[6-9]00)\b/i.test(style)) inner = wrapInline(inner, '**');
        out += inner;
        prevEmptyBlock = false;
        prevParagraphBlock = false;
        continue;
      }
      out += serializeNodes(Array.from(child.childNodes || []), ctx);
      prevEmptyBlock = false;
      prevParagraphBlock = false;
    }
    return out;
  }

  /**
   * The sentence the author wrote: text nodes verbatim, rich formatting
   * serialized to Markdown/HTML, each mention as its title, and a line or
   * block break as a newline. Nothing about the mention markup — no id, no
   * class, no attribute — may appear in the result, because what the model
   * receives has to be clean Markdown/prose and not a mention-DOM document.
   */
  function composerText(node) {
    if (!node) return '';
    return serializeNodes(Array.from(node.childNodes || []), {
      listDepth: 0,
      inPre: false,
      inlineOnly: false,
      ownerTag: '',
    });
  }

  /**
   * Visible plain-text projection matching DOM character and line-break offsets
   * (without Markdown formatting markers), used for caret, `@token` detection,
   * and range-preserving mention splicing.
   */
  function composerPlainText(node) {
    if (!node) return '';
    let out = '';
    let prevEmptyBlock = false;
    const kids = Array.from(node.childNodes || []);
    const ownerTag = String(node.tagName || '').toLowerCase();
    for (let idx = 0; idx < kids.length; idx++) {
      const child = kids[idx];
      if (isMention(child) || isSkillCommand(child)) {
        out += isSkillCommand(child)
          ? (child.textContent || ('/' + child.getAttribute(SKILL_ATTR)))
          : (child.textContent || '');
        prevEmptyBlock = false;
      } else if (child.nodeType === 3) {
        out += normalizeNewlines(child.nodeValue ?? child.data ?? '');
        prevEmptyBlock = false;
      } else if (child.nodeType === 1) {
        const tag = String(child.tagName || '').toLowerCase();
        if (tag === 'br') {
          const isTrailingSentinel = idx === kids.length - 1
            && BLOCK_WRAPPERS.has(ownerTag)
            && out !== '';
          if (!isTrailingSentinel) out += '\n';
        } else if (tag === 'hr') {
          if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
          prevEmptyBlock = false;
        } else if (BLOCKS.includes(tag) || tag === 'tr') {
          if (out && (!out.endsWith('\n') || prevEmptyBlock)) out += '\n';
          if (isOnlyBr(child)) {
            prevEmptyBlock = true;
          } else {
            out += composerPlainText(child);
            prevEmptyBlock = false;
          }
        } else {
          if ((tag === 'ul' || tag === 'ol' || tag === 'table') && out && (!out.endsWith('\n') || prevEmptyBlock)) {
            out += '\n';
          }
          out += composerPlainText(child);
          prevEmptyBlock = false;
        }
      }
    }
    return out;
  }

  /** Whether the composer holds rich semantic formatting beyond plain text, breaks, and mentions. */
  function hasRichFormatting(node) {
    if (!node) return false;
    for (const child of node.childNodes || []) {
      if (isMention(child) || isSkillCommand(child) || child.nodeType !== 1) continue;
      const tag = String(child.tagName || '').toLowerCase();
      if (RICH_TAGS.has(tag)) return true;
      if (tag === 'span' && /(?:font-weight|font-style|text-decoration)/i.test(attr(child, 'style'))) return true;
      if (hasRichFormatting(child)) return true;
    }
    return false;
  }

  /**
   * The `@token` the caret sits in, or null. Not every `@` opens the picker: it
   * must begin the message or follow whitespace, so an author can still type an
   * email address. An empty query is still a token — that is the state the
   * instant after typing `@`.
   */
  function mentionToken(text, caret) {
    const upto = String(text == null ? '' : text).slice(0, caret);
    // A title may contain spaces ("Research note 0159"). A newline or a
    // second @ ends the filter. An @ inside a word is still an email address.
    const found = upto.match(/(^|\s)@([^@\n]*)$/);
    if (!found) return null;
    return { start: upto.length - found[2].length - 1, query: found[2] };
  }

  /**
   * The `/prefix` skill token the caret sits in, or null (REQ-PAP-042,
   * DET-PAP-199, issue #2198). Matches `/` at the start of text or after
   * whitespace so non-empty drafts work anywhere while URLs and mid-word
   * slashes never trigger the picker.
   */
  function slashToken(text, caret) {
    const body = String(text == null ? '' : text);
    const pos = Math.max(0, Math.min(body.length, caret == null ? body.length : caret));
    const upto = body.slice(0, pos);
    const found = upto.match(/(^|\s)\/([A-Za-z0-9_-]*)$/);
    if (!found) return null;
    return { start: pos - found[2].length - 1, end: pos, query: found[2] };
  }

  /**
   * Extract the first standalone enabled `/<skill-name>` token anywhere in a
   * submitted message, stripping only that token cleanly and leaving unknown
   * `/token` text, URLs, and paths verbatim (REQ-PAP-042, DET-PAP-199, #2198).
   */
  function parseSkillInvocation(message, skills) {
    const raw = String(message == null ? '' : message);
    const known = new Set((Array.isArray(skills) ? skills : []).map(skill => skill && skill.name).filter(Boolean));
    if (!known.size) return { skill: null, text: raw };
    for (const match of raw.matchAll(/(^|\s)\/([A-Za-z0-9_-]+)(?=$|\s)/g)) {
      const name = match[2];
      if (!known.has(name)) continue;
      const slashStart = match.index + match[1].length;
      const tokenEnd = match.index + match[0].length;
      const before = raw.slice(0, slashStart);
      const after = raw.slice(tokenEnd);
      const beforeTrimmed = before.replace(/[ \t]+$/, '');
      let joined;
      if (beforeTrimmed && after) {
        if (beforeTrimmed.endsWith('\n') && after.startsWith('\n')) {
          joined = beforeTrimmed + after.slice(1);
        } else if (beforeTrimmed.endsWith('\n') || after.startsWith('\n')) {
          joined = beforeTrimmed + after.replace(/^[ \t]+/, '');
        } else {
          joined = beforeTrimmed + ' ' + after.replace(/^[ \t]+/, '');
        }
      } else {
        joined = beforeTrimmed + after.replace(/^[ \t]+/, '');
      }
      return {
        skill: name,
        text: joined.trim() || ('Create this content using the ' + name + ' skill.'),
      };
    }
    return { skill: null, text: raw };
  }

  /**
   * Where the token a choice was made for is *now*, if it is still there
   * (issue #331).
   *
   * Attaching a reference is a round trip, and the mention is spliced when it
   * returns. Re-reading the token at that moment protects against splicing at
   * offsets that went stale — but position alone is not identity: an author who
   * keeps typing has a *different* `@word` under the caret by then, and
   * splicing there renames the word they are writing and loses the document
   * they were reaching for. Anchors follow the same rule on the document side
   * (DET-PAP-138): what is found is found by identity, never by where it last
   * was.
   *
   * Identity here is the characters themselves. The chosen word must still
   * begin where it began and still read as it read, and it must still be a
   * token — at the start or after whitespace. Typing more of it is the same
   * word (`@Sty` → `@Styl`), so the returned `end` covers the whole run and
   * the caller replaces all of it. Anything else — the word edited, deleted,
   * or pushed along by an insertion before it — returns null, and the caller
   * leaves the sentence alone and says the document was attached without being
   * named.
   */
  function locateMentionToken(text, chosenFor) {
    if (!chosenFor) return null;
    const body = String(text == null ? '' : text);
    const opener = '@' + chosenFor.query;
    if (body.slice(chosenFor.start, chosenFor.start + opener.length) !== opener) return null;
    const before = chosenFor.start === 0 ? '' : body[chosenFor.start - 1];
    if (before && !/\s/.test(before)) return null;
    // The chosen title, including spaces already typed, is one token. Only a
    // further letter of its last word is that same title growing. A space
    // after it is the sentence and must not be swallowed.
    let end = chosenFor.start + opener.length;
    const more = body.slice(end).match(/^[^\s@\n]*/);
    if (more) end += more[0].length;
    return { start: chosenFor.start, query: body.slice(chosenFor.start + 1, end), end };
  }

  function locateSkillToken(text, chosenFor) {
    if (!chosenFor) return null;
    const body = String(text == null ? '' : text);
    const opener = '/' + chosenFor.query;
    if (body.slice(chosenFor.start, chosenFor.start + opener.length) !== opener) return null;
    const before = chosenFor.start === 0 ? '' : body[chosenFor.start - 1];
    if (before && !/\s/.test(before)) return null;
    let end = chosenFor.start + opener.length;
    const more = body.slice(end).match(/^[A-Za-z0-9_-]*/);
    if (more) end += more[0].length;
    return { start: chosenFor.start, query: body.slice(chosenFor.start + 1, end), end };
  }

  /**
   * The distinct skill command names invoked by pills in `node`, in order of
   * first appearance.
   */
  function invokedSkills(node) {
    const names = [];
    const seen = new Set();
    const walk = parent => {
      for (const child of (parent && parent.childNodes) || []) {
        if (isSkillCommand(child)) {
          const name = String(child.getAttribute(SKILL_ATTR) || '').trim();
          if (name && !seen.has(name)) {
            seen.add(name);
            names.push(name);
          }
        } else if (child.nodeType === 1) {
          walk(child);
        }
      }
    };
    walk(node);
    return names;
  }

  /** Filter enabled skills matching a typed `/` prefix. */
  function offerSkillRows(query, skills) {
    const prefix = String(query == null ? '' : query).toLowerCase();
    return (skills || []).filter(skill => skill && skill.name && String(skill.name).toLowerCase().startsWith(prefix));
  }

  /**
   * Split user message text into ordered plain-text, validated mention, and
   * validated `/skill` segments for chat-history bubble rendering without HTML
   * injection or false positives inside URLs/mid-word tokens.
   */
  function splitInlineTokens(text, mentions, skills) {
    const body = String(text == null ? '' : text);
    if (!body) return [];
    const mentionList = (mentions || [])
      .filter(m => m && m.label)
      .slice()
      .sort((a, b) => String(b.label).length - String(a.label).length);
    const skillSet = new Set(
      (skills || [])
        .map(s => (typeof s === 'string' ? s : s && s.name))
        .filter(Boolean),
    );
    const matches = [];
    let i = 0;
    while (i < body.length) {
      const ch = body[i];
      const atBoundary = i === 0 || /\s/.test(body[i - 1]);
      if (atBoundary && ch === '@' && mentionList.length) {
        const hit = mentionList.find(m => body.startsWith('@' + m.label, i));
        if (hit) {
          matches.push({ type: 'mention', start: i, end: i + 1 + hit.label.length, label: '@' + hit.label, mention: hit });
          i += 1 + hit.label.length;
          continue;
        }
      }
      if (atBoundary && ch === '/' && skillSet.size) {
        const tail = body.slice(i + 1).match(/^([A-Za-z0-9_-]+)(?=$|\s)/);
        if (tail && skillSet.has(tail[1])) {
          matches.push({ type: 'skill', start: i, end: i + 1 + tail[1].length, name: tail[1], label: '/' + tail[1] });
          i += 1 + tail[1].length;
          continue;
        }
      }
      i += 1;
    }
    if (!matches.length) return [{ type: 'text', text: body }];
    const segments = [];
    let cursor = 0;
    for (const match of matches) {
      if (match.start > cursor) segments.push({ type: 'text', text: body.slice(cursor, match.start) });
      if (match.type === 'mention') segments.push({ type: 'mention', label: match.label, mention: match.mention });
      else segments.push({ type: 'skill', name: match.name, label: match.label });
      cursor = match.end;
    }
    if (cursor < body.length) segments.push({ type: 'text', text: body.slice(cursor) });
    return segments;
  }

  /**
   * The source ids this composer currently names, in document order.
   * Duplicates are kept: a document mentioned twice is not the same state as
   * one mentioned once and once removed.
   */
  function mentionedSources(node) {
    const ids = [];
    const walk = parent => {
      for (const child of (parent && parent.childNodes) || []) {
        if (isMention(child)) ids.push(child.getAttribute(SOURCE_ATTR));
        else if (child.nodeType === 1) walk(child);
      }
    };
    walk(node);
    return ids;
  }

  /**
   * Whether an apparently empty rich composer still contains browser-created
   * DOM that must be removed so value, accessibility, and `:empty` agree.
   * Deliberately do not trim: whitespace the author entered is content.
   */
  function needsEmptyNormalization(serializedText, visibleText, hasMentions, hasChildren) {
    return !!hasChildren
      && visibleText === ''
      && !hasMentions
      && /^\n*$/.test(serializedText);
  }

  /** Sources the `@` offer names: folders and files on disk, never parked. */
  function offerableSource(source) {
    return !!source
      && source.in_context !== false
      && (!source.kind || source.kind === 'folder' || source.kind === 'disk_file');
  }

  /**
   * The rows of the `@` offer, in order (issue #1424, REQ-PAP-153): one action
   * row to choose a new folder or file, then this chat's in-context folders and
   * files whose names match the typed text, then the matching documents in the
   * order the caller already ranked them. Names that start with the text come
   * before names that only contain it, each group alphabetical.
   *
   * Typed text that matches nothing gives no rows at all, so an `@word` that
   * names nothing closes the offer as it always did, and Enter still sends.
   */
  function offerRows(query, sources, documents, folders, options) {
    const { complete = false, titleOf = doc => doc.title, includeChoose = true } = options || {};
    const typed = String(query == null ? '' : query).toLowerCase();
    const collator = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true });
    const byId = (left, right) => (String(left) < String(right) ? -1 : String(left) > String(right) ? 1 : 0);
    const sourceRows = (sources || [])
      .filter(offerableSource)
      .map(source => ({ source, at: String(source.name || '').toLowerCase().indexOf(typed) }))
      .filter(entry => !typed || entry.at >= 0)
      .sort((left, right) => ((left.at === 0 ? 0 : 1) - (right.at === 0 ? 0 : 1))
        || collator.compare(String(left.source.name || ''), String(right.source.name || ''))
        || byId(left.source.id, right.source.id))
      .map(entry => ({ kind: 'source', source: entry.source }));
    // Issue #1434: library folders join the document rows. Within each match
    // class — starts with the text, then only contains it — the class's
    // folders, collated, come before its documents, which keep their order.
    const prefixOf = name => !typed || String(name || '').toLowerCase().indexOf(typed) === 0;
    const folderRows = (folders || [])
      .filter(folder => !typed || String(folder.name || '').toLowerCase().indexOf(typed) >= 0)
      .sort((left, right) => collator.compare(String(left.name || ''), String(right.name || ''))
        || byId(left.id, right.id));
    const docs = documents || [];
    const prefixDocs = docs.filter(doc => prefixOf(titleOf(doc)));
    const containsDocs = docs.filter(doc => !prefixOf(titleOf(doc)));
    const prefixFolders = folderRows.filter(folder => prefixOf(folder.name));
    // The contains-class folders follow the last starts-with document, which
    // is known only once a contains document arrived or no page is left.
    const containsFolders = containsDocs.length || complete
      ? folderRows.filter(folder => !prefixOf(folder.name)) : [];
    const documentRows = [
      ...prefixFolders.map(folder => ({ kind: 'folder', folder })),
      ...prefixDocs.map(doc => ({ kind: 'document', doc })),
      ...containsFolders.map(folder => ({ kind: 'folder', folder })),
      ...containsDocs.map(doc => ({ kind: 'document', doc })),
    ];
    if (!includeChoose) {
      if (!sourceRows.length && !documentRows.length) return [];
      return [...sourceRows, ...documentRows];
    }
    if (typed && !sourceRows.length && !documentRows.length) return [];
    return [{ kind: 'choose' }, ...sourceRows, ...documentRows];
  }

  /** The row the offer highlights first: the first match, never the action. */
  function initialHighlight(rows) {
    const first = (rows || []).findIndex(row => row.kind !== 'choose');
    return first < 0 ? 0 : first;
  }

  return {
    MENTION_CLASS, SOURCE_ATTR, SKILL_CLASS, SKILL_ATTR, isMention, isSkillCommand,
    composerText, composerPlainText, hasRichFormatting,
    mentionToken, locateMentionToken, slashToken, locateSkillToken, parseSkillInvocation,
    mentionedSources, invokedSkills, needsEmptyNormalization,
    offerRows, offerSkillRows, initialHighlight, splitInlineTokens,
  };
}));
