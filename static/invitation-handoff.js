// Papyrus invitation hand-off (UT-PAP-155 / UT-PAP-161 / DET-PAP-126 /
// REQ-PAP-149 / REQ-PAP-151).
//
// An invitation always travels out of band, so the message that carries it is
// the part the user actually hands over — and the part that has to explain the
// model without them writing a word of it. Assembly is pure over its inputs so
// it can be tested without a DOM, and so the same text is what gets copied,
// what gets saved, and what fills the mail draft.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusInvitationHandoff = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // The one page written for the person holding this message (REQ-PAP-151).
  //
  // A constant here rather than nine copies in the catalogs: a URL repeated
  // per locale is nine independent chances for one to be mistyped, left behind
  // by a path change, or dropped by a translator who saw only prose. The
  // catalogs interpolate it as {url} and own the words around it.
  const INVITED_URL = 'https://www.papyrusapp.net/invited';

  // `t` is the caller's resolver, so every line comes from the active catalog
  // and no English survives in another locale.
  //
  // Order is for the reader this message actually has: somebody who has never
  // used Papyrus, because being invited is how using it begins (issue #274).
  // Say what this is, then where to start, and only then give an instruction —
  // the old order opened by telling a stranger to open an application they do
  // not have, and offered the website near the end as an afterthought.
  function handoffMessage(t, { name, token, expires, askBack }) {
    const parts = [
      t('connect.handoffGreeting', { name: name || t('connect.handoffNoName') }),
      '',
      t('connect.handoffBody'),
      '',
      // The reader is being asked to paste several hundred characters of
      // base64 into a product they may never have heard of. Unexplained, that
      // is shaped exactly like a phishing message; the walkthrough is what
      // makes it an invitation instead.
      t('connect.handoffStart', { url: INVITED_URL }),
      '',
      t('connect.handoffTokenLabel'),
      '',
      token,
      '',
      t('connect.handoffExpiry', { date: expires }),
      '',
      // Last, because only a reader who already has Papyrus can act on it.
      t('connect.handoffRoute'),
    ];
    if (askBack) parts.push('', t('connect.handoffAskBack'));
    return parts.join('\n');
  }

  // A plain mailto: handed to the platform opener, exactly as an ordinary mail
  // link is. Papyrus holds no mail account, contacts no server, and keeps no
  // address: composing the draft is the last thing it touches.
  //
  // Every component is percent-encoded, so a body carrying newlines, `&`, `#`,
  // or multibyte text survives the client's own decoding intact — a mangled
  // token is a connection that fails silently later.
  function mailtoUrl({ email, subject, body }) {
    return 'mailto:' + encodeURIComponent(email || '')
      + '?subject=' + encodeURIComponent(subject || '')
      + '&body=' + encodeURIComponent(body || '');
  }

  return { handoffMessage, mailtoUrl, INVITED_URL };
});
