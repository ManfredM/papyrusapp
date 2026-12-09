// The Store workspace's projections (issue #1697, REQ-PAP-416..418,
// DET-PAP-422): the Library-shaped tree of kinds, Yours and Owner, the state
// Badge of an offer, when Offer in the Store may send, and every Store
// refusal in plain words. Pure; static/features/store.js draws with it.
(function installStoreWorkspace(root) {
  'use strict';
  const DOCUMENT_KINDS = Object.freeze(['business', 'templates', 'interactive', 'teaching', 'papers']);
  const KINDS = Object.freeze([...DOCUMENT_KINDS, 'skills']);
  // REQ-PAP-416: the content card's status variants per state.
  const STATE_VARIANTS = Object.freeze({ in_review: 'info', listed: 'success', declined: 'caution', withdrawn: 'info', taken_down: 'caution', replaced: 'info' });
  const LIMITS = Object.freeze({ title: 300, summary: 140, description: 2000, reason: 500 });

  // A folder counts every document once, however many folders below it show
  // it (DET-PAP-422): each entry's `ref` is its listing id.
  const refsBelow = new WeakMap();
  function folder(id, title, text, documents, children) {
    children = children || [];
    const refs = new Set(documents.map((entry) => entry.ref));
    for (const child of children) for (const ref of refsBelow.get(child)) refs.add(ref);
    const node = {
      scope: { id: 'store/folder/' + id, title, count: refs.size, directCount: documents.length,
        summary: { state: 'current', label: text ? 'Summary' : 'Summary', text: text || '' }, actionPolicy: { addDocument: false, addFolder: false, deleteFolder: false } },
      documents, children,
    };
    refsBelow.set(node, refs);
    return node;
  }

  // The tree the Library's tree workspace draws with sibling roots (issue
  // #1750): Store, with the newest listings and the five kinds; then Yours ›
  // Your documents for a publisher; then Owner › Review for the owner. The
  // container `activities` is never drawn. `entries` maps every card id to
  // its source.
  function project({ items = [], mine = [], review = [], role = {}, labels }) {
    const entries = new Map();
    const docs = (folderId, list, source) => list.map((item) => {
      const id = 'store/document/' + folderId + '/' + item.item_id;
      entries.set(id, { source, item });
      return { id, ref: item.item_id };
    });
    const kinds = KINDS.map((kind) => folder(kind, labels.kinds[kind].title, labels.kinds[kind].text, docs(kind, items.filter((item) => item.kind === kind), 'catalogue')));
    const roots = [folder('root', labels.store, labels.newest, docs('root', items, 'catalogue'), kinds)];
    if (role.publisher) roots.push(folder('yours', labels.yours, labels.yoursText, [], [folder('your-documents', labels.yourDocuments, labels.yourDocumentsText, docs('your-documents', mine, 'mine'))]));
    if (role.owner) roots.push(folder('owner', labels.owner, labels.ownerText, [], [folder('review', labels.review, labels.reviewText(review.length), docs('review', review, 'review'))]));
    return { tree: folder('activities', labels.store, '', [], roots), entries };
  }

  function stateBadge(state, labels) {
    if (!Object.prototype.hasOwnProperty.call(STATE_VARIANTS, state)) throw new TypeError('unknown offer state: ' + state);
    return { text: labels.states[state], variant: STATE_VARIANTS[state] };
  }

  const filled = (value, max) => typeof value === 'string' && value.trim().length >= 1 && value.trim().length <= max;
  // REQ-PAP-416: Send for review only when every field is filled and the Switch is on.
  function offerReady(fields) {
    return Boolean(fields) && Number.isInteger(fields.index) && DOCUMENT_KINDS.includes(fields.kind)
      && filled(fields.summary, LIMITS.summary) && filled(fields.description, LIMITS.description) && fields.rights === true;
  }
  // REQ-PAP-456: Send skill for review only when every field is filled and the Switch is on.
  function skillOfferReady(fields) {
    return Boolean(fields)
      && typeof fields.installation_id === 'string' && fields.installation_id.trim().length > 0
      && Number.isInteger(fields.version_index) && fields.version_index >= 1
      && filled(fields.title, LIMITS.title)
      && filled(fields.summary, LIMITS.summary)
      && filled(fields.description, LIMITS.description)
      && fields.rights === true;
  }

  // Every Store refusal in plain words; the code never shows.
  function refusal(error, labels) {
    const code = error && (error.code || error.error);
    return labels.errors[code] || labels.errors.unknown;
  }

  // Sizes count in units of 1,024, as everywhere in Papyrus.
  function size(bytes) {
    const units = ['B', 'KB', 'MB', 'GB'];
    let value = Number(bytes) || 0, unit = 0;
    while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
    return (unit === 0 ? String(Math.round(value)) : value.toFixed(value < 10 ? 1 : 0)) + ' ' + units[unit];
  }

  const api = Object.freeze({ KINDS, DOCUMENT_KINDS, STATE_VARIANTS, LIMITS, project, stateBadge, offerReady, skillOfferReady, refusal, size });
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.PapyrusStoreWorkspace = api;
})(typeof window !== 'undefined' ? window : globalThis);
