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
  /** Elements a browser wraps a new line in while a rich text field is edited. */
  const BLOCKS = ['div', 'p', 'li', 'blockquote', 'pre'];

  function isMention(node) {
    return !!node
      && node.nodeType === 1
      && typeof node.getAttribute === 'function'
      && node.getAttribute(SOURCE_ATTR) !== null
      && String(node.className || '').split(/\s+/).includes(MENTION_CLASS);
  }

  /**
   * The sentence the author wrote: text nodes verbatim, each mention as its
   * title, a line break as a newline. Nothing about the markup — no id, no
   * class, no attribute — may appear in the result, because what the model
   * receives has to be a sentence and not a document.
   */
  function composerText(node) {
    if (!node) return '';
    let out = '';
    for (const child of node.childNodes || []) {
      if (isMention(child)) {
        out += child.textContent || '';
      } else if (child.nodeType === 3) {
        out += child.nodeValue || '';
      } else if (child.nodeType === 1) {
        const tag = String(child.tagName || '').toLowerCase();
        if (tag === 'br') {
          out += '\n';
        } else {
          // Browsers wrap a new line in a block element of their own choosing
          // when a rich text field is edited, so a block boundary is a line
          // break here whatever element the browser reached for.
          if (BLOCKS.includes(tag) && out && !out.endsWith('\n')) out += '\n';
          out += composerText(child);
        }
      }
    }
    return out;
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
    const { complete = false, titleOf = doc => doc.title } = options || {};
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
    if (typed && !sourceRows.length && !documentRows.length) return [];
    return [{ kind: 'choose' }, ...sourceRows, ...documentRows];
  }

  /** The row the offer highlights first: the first match, never the action. */
  function initialHighlight(rows) {
    const first = (rows || []).findIndex(row => row.kind !== 'choose');
    return first < 0 ? 0 : first;
  }

  return {
    MENTION_CLASS, SOURCE_ATTR, isMention, composerText, mentionToken,
    locateMentionToken, mentionedSources, needsEmptyNormalization,
    offerRows, initialHighlight,
  };
}));
