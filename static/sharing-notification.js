// Papyrus — profile-local sharing attention state, independent of DOM rendering.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusSharingNotification = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const STORAGE_KEY = 'papyrus-sharing-seen-v1';
  const ids = (items, pick) => [...new Set(items.map(pick)
    .filter(value => typeof value === 'string' && value))];

  function create(storage) {
    let seen = null;
    let documentIds = [];
    let reviewIds = [];
    let unresolvedReviews = 0;

    function read() {
      try {
        const raw = storage.getItem(STORAGE_KEY);
        if (!raw) return null;
        const parsed = JSON.parse(raw);
        if (!parsed || !Array.isArray(parsed.documents) || !Array.isArray(parsed.reviews)) return null;
        return {
          documents: new Set(parsed.documents.filter(value => typeof value === 'string')),
          reviews: new Set(parsed.reviews.filter(value => typeof value === 'string')),
        };
      } catch (_) { return null; }
    }

    function write() {
      if (!seen) return false;
      try {
        storage.setItem(STORAGE_KEY, JSON.stringify({
          documents: [...seen.documents], reviews: [...seen.reviews],
        }));
        return true;
      } catch (_) { return false; }
    }

    function snapshot() {
      const newDocuments = seen
        ? documentIds.filter(id => !seen.documents.has(id)).length : 0;
      const newReviews = unresolvedReviews;
      const total = newDocuments + newReviews;
      return {
        initialized: Boolean(seen),
        documentIds: documentIds.slice(),
        reviewIds: reviewIds.slice(),
        seenDocuments: new Set(seen ? seen.documents : []),
        seenReviews: new Set(seen ? seen.reviews : []),
        newDocuments,
        newReviews,
        total,
        badge: total > 99 ? '99+' : String(total),
      };
    }

    function update(inbox, reviews) {
      const readInbox = Array.isArray(inbox);
      const readReviews = Array.isArray(reviews);
      if (readInbox) documentIds = ids(inbox, item => item.name);
      if (readReviews) {
        reviewIds = ids(reviews, item => item.envelope?.payload?.envelope_id);
        unresolvedReviews = reviews.length
          ? Math.max(0, Number(reviews[0].unresolved_count) || 0) : 0;
      }
      if (!seen) {
        seen = read() || {
          documents: new Set(documentIds), reviews: new Set(reviewIds),
        };
      }
      if (readInbox) {
        const current = new Set(documentIds);
        seen.documents = new Set([...seen.documents].filter(id => current.has(id)));
      }
      if (readReviews) {
        const current = new Set(reviewIds);
        seen.reviews = new Set([...seen.reviews].filter(id => current.has(id)));
      }
      write();
      return snapshot();
    }

    function mark(name) {
      if (!seen) return snapshot();
      if (name === 'inbox') {
        for (const id of documentIds) seen.documents.add(id);
      } else if (name !== 'reviews') {
        return snapshot();
      }
      write();
      return snapshot();
    }

    function setUnresolved(value) {
      unresolvedReviews = Math.max(0, Number(value) || 0);
      return snapshot();
    }

    return { update, mark, setUnresolved, snapshot };
  }

  return { STORAGE_KEY, create };
});
