// Papyrus — pure direct-image-drop boundary projection (DET-PAP-188).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusImageDrop = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const SUPPORTED_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/svg+xml'];

  function nearestImageDropBoundary(items, x, y) {
    const eligible = (items || []).filter(item => item && item.id
      && item.display !== 'inline' && item.display !== 'none'
      && item.rect && item.rect.width > 0 && item.rect.height > 0);
    if (!eligible.length) return { anchor_id: null, position: 'append', marker: null };
    const contains = item => x >= item.rect.left && x <= item.rect.right
      && y >= item.rect.top && y <= item.rect.bottom;
    const distance = item => y < item.rect.top ? item.rect.top - y
      : (y > item.rect.bottom ? y - item.rect.bottom : 0);
    const selected = eligible.slice().sort((a, b) => {
      const inside = Number(contains(b)) - Number(contains(a));
      if (inside) return inside;
      const near = distance(a) - distance(b);
      if (near) return near;
      return (b.depth || 0) - (a.depth || 0);
    })[0];
    const before = y < selected.rect.top + selected.rect.height / 2;
    const top = before ? selected.rect.top : selected.rect.bottom;
    return {
      anchor_id: selected.id,
      position: before ? 'before' : 'after',
      marker: { top, left: selected.rect.left, width: selected.rect.width },
    };
  }

  function fileDecision(files, maxBytes = 16 * 1024 * 1024) {
    const list = Array.from(files || []);
    if (list.length !== 1) return { ok: false, code: 'image_drop_multiple' };
    const file = list[0];
    if (!file || file.size === 0) return { ok: false, code: 'image_drop_empty' };
    if (file.size > maxBytes) return { ok: false, code: 'image_drop_too_large' };
    const type = String(file.type || '').toLowerCase();
    if (!SUPPORTED_TYPES.includes(type)) {
      return { ok: false, code: 'image_drop_unsupported' };
    }
    return { ok: true, file };
  }

  function dragDecision(dataTransfer) {
    const types = Array.from(dataTransfer?.types || []);
    if (!types.includes('Files')) return { ok: false, code: 'not_file' };
    const items = Array.from(dataTransfer?.items || []).filter(item => item?.kind === 'file');
    // Desktop drag data is protected until drop in conforming browsers. An
    // advertised file drag with no readable items is therefore unknown, not
    // invalid; fileDecision remains authoritative once files are revealed.
    if (!items.length) return { ok: true };
    if (items.length !== 1) return { ok: false, code: 'image_drop_multiple' };
    const type = String(items[0].type || '').toLowerCase();
    if (type && !SUPPORTED_TYPES.includes(type)) {
      return { ok: false, code: 'image_drop_unsupported' };
    }
    return { ok: true };
  }

  return { nearestImageDropBoundary, fileDecision, dragDecision };
});
