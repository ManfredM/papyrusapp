// REQ-PAP-466 / DET-PAP-490 (issue #2357): in-document visible-text search helpers.
(function (root) {
  "use strict";

  const MIN_QUERY_CHARS = 2;
  const DEBOUNCE_MS = 180;
  const COMBINING_MARK_RE = /^\p{M}$/u;
  const WHITESPACE_RE = /\s/;

  function queryLength(raw) {
    return Array.from(String(raw ?? "").trim()).length;
  }

  function normalizeText(value) {
    return String(value ?? "").normalize("NFC").toLowerCase();
  }

  function parseQuery(raw) {
    const source = String(raw ?? "");
    const phrases = [];
    const terms = [];
    const seenPhrases = new Set();
    const seenTerms = new Set();
    const seenClauses = new Set();
    const clauses = [];

    const addPhrase = (rawPhrase) => {
      const normalized = normalizeText(rawPhrase).replace(/\s+/g, " ").trim();
      if (!normalized) return;
      if (!seenPhrases.has(normalized)) {
        seenPhrases.add(normalized);
        phrases.push(normalized);
      }
      if (!seenClauses.has(normalized)) {
        seenClauses.add(normalized);
        clauses.push(normalized);
      }
    };

    const addTerms = (rawSegment) => {
      for (const token of String(rawSegment).trim().split(/\s+/)) {
        const normalized = normalizeText(token);
        if (!normalized) continue;
        if (!seenTerms.has(normalized)) {
          seenTerms.add(normalized);
          terms.push(normalized);
        }
        if (!seenClauses.has(normalized)) {
          seenClauses.add(normalized);
          clauses.push(normalized);
        }
      }
    };

    let index = 0;
    while (index < source.length) {
      const openQuote = source.indexOf('"', index);
      if (openQuote < 0) {
        addTerms(source.slice(index));
        break;
      }
      if (openQuote > index) {
        addTerms(source.slice(index, openQuote));
      }
      const closeQuote = source.indexOf('"', openQuote + 1);
      if (closeQuote < 0) {
        // An unclosed trailing quote falls back to ordinary unquoted terms.
        addTerms(source.slice(openQuote + 1));
        break;
      }
      addPhrase(source.slice(openQuote + 1, closeQuote));
      index = closeQuote + 1;
    }

    return { terms, phrases, clauses };
  }

  function buildIndex(segments) {
    const chars = [];
    const map = [];
    let currentBlockId = null;
    let blockHasContent = false;

    const trimTrailingBlockSpaces = () => {
      while (chars.length > 0 && chars[chars.length - 1] === " ") {
        chars.pop();
        map.pop();
      }
    };

    const emitBoundary = () => {
      trimTrailingBlockSpaces();
      if (chars.length > 0 && chars[chars.length - 1] !== "\n") {
        chars.push("\n");
        map.push({ nodeIndex: -1, startOffset: 0, endOffset: 0 });
      }
    };

    const emitSpace = (nodeIndex, startOffset, endOffset) => {
      if (!blockHasContent || chars.length === 0) return;
      const last = chars[chars.length - 1];
      if (last === " " || last === "\n") return;
      chars.push(" ");
      map.push({ nodeIndex, startOffset, endOffset });
    };

    if (Array.isArray(segments)) {
      for (let idx = 0; idx < segments.length; idx += 1) {
        const seg = segments[idx];
        if (!seg || typeof seg.text !== "string" || seg.text.length === 0) continue;
        const nodeIndex = Number.isInteger(seg.nodeIndex) ? seg.nodeIndex : idx;
        const blockId = seg.blockId ?? null;
        if (blockId !== currentBlockId) {
          emitBoundary();
          currentBlockId = blockId;
          blockHasContent = false;
        }
        const text = seg.text;
        let pos = 0;
        while (pos < text.length) {
          if (WHITESPACE_RE.test(text[pos])) {
            const wsStart = pos;
            while (pos < text.length && WHITESPACE_RE.test(text[pos])) pos += 1;
            emitSpace(nodeIndex, wsStart, pos);
            continue;
          }
          const clusterStart = pos;
          const baseCp = text.codePointAt(pos);
          pos += baseCp > 0xffff ? 2 : 1;
          while (pos < text.length) {
            const nextCp = text.codePointAt(pos);
            const nextStr = String.fromCodePoint(nextCp);
            if (!COMBINING_MARK_RE.test(nextStr)) break;
            pos += nextCp > 0xffff ? 2 : 1;
          }
          const clusterEnd = pos;
          const normalized = normalizeText(text.slice(clusterStart, clusterEnd));
          if (!normalized) continue;
          for (let i = 0; i < normalized.length; i += 1) {
            chars.push(normalized[i]);
            map.push({ nodeIndex, startOffset: clusterStart, endOffset: clusterEnd });
          }
          blockHasContent = true;
        }
      }
    }

    trimTrailingBlockSpaces();
    while (chars.length > 0 && chars[chars.length - 1] === "\n") {
      chars.pop();
      map.pop();
    }

    return { haystack: chars.join(""), map };
  }

  function findMatches(segments, rawQuery) {
    if (queryLength(rawQuery) < MIN_QUERY_CHARS) {
      return { eligible: false, matches: [] };
    }
    const parsed = parseQuery(rawQuery);
    if (parsed.clauses.length === 0) {
      return { eligible: false, matches: [] };
    }
    const { haystack, map } = buildIndex(segments);
    if (!haystack) {
      return { eligible: true, matches: [] };
    }

    const spans = [];
    for (const clause of parsed.clauses) {
      let foundAny = false;
      let from = 0;
      while (from <= haystack.length - clause.length) {
        const at = haystack.indexOf(clause, from);
        if (at < 0) break;
        const end = at + clause.length;
        const startEntry = map[at];
        const endEntry = map[end - 1];
        if (startEntry && endEntry && startEntry.nodeIndex >= 0 && endEntry.nodeIndex >= 0) {
          foundAny = true;
          spans.push({ start: at, end });
        }
        from = end;
      }
      if (!foundAny) {
        return { eligible: true, matches: [] };
      }
    }

    spans.sort((a, b) => a.start - b.start || b.end - a.end);
    const merged = [];
    for (const span of spans) {
      const prev = merged[merged.length - 1];
      if (prev && span.start < prev.end) {
        if (span.end > prev.end) prev.end = span.end;
      } else {
        merged.push({ start: span.start, end: span.end });
      }
    }

    const matches = merged.map(({ start, end }) => ({
      startNode: map[start].nodeIndex,
      startOffset: map[start].startOffset,
      endNode: map[end - 1].nodeIndex,
      endOffset: map[end - 1].endOffset,
    }));

    return { eligible: true, matches };
  }

  function stepIndex(currentIndex, total, direction = "next") {
    if (!Number.isInteger(total) || total <= 0) return -1;
    if (direction === "prev") {
      if (!Number.isInteger(currentIndex) || currentIndex < 0 || currentIndex >= total) {
        return total - 1;
      }
      return (currentIndex - 1 + total) % total;
    }
    if (!Number.isInteger(currentIndex) || currentIndex < 0 || currentIndex >= total) {
      return 0;
    }
    return (currentIndex + 1) % total;
  }

  function shortcutAction(event, options = {}) {
    if (!event || event.defaultPrevented || event.altKey) return null;
    const key = typeof event.key === "string" ? event.key : "";
    const lower = key.toLowerCase();
    const mod = Boolean(event.metaKey || event.ctrlKey);
    const shift = Boolean(event.shiftKey);
    if (mod && !shift && lower === "f") return "open";
    if ((mod && lower === "g") || key === "F3") return shift ? "prev" : "next";
    if (options && options.findOpen && key === "Escape" && !mod && !shift) return "close";
    return null;
  }

  const api = Object.freeze({
    MIN_QUERY_CHARS,
    DEBOUNCE_MS,
    queryLength,
    normalizeText,
    parseQuery,
    buildIndex,
    findMatches,
    stepIndex,
    shortcutAction,
  });

  if (typeof module === "object" && module.exports) module.exports = api;
  root.PapyrusDocumentFind = api;
})(typeof window !== "undefined" ? window : globalThis);
