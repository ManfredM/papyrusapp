# Locale catalogue sources

These nine JSON objects are the canonical interface-message catalogues. Edit the
appropriate locale file, then run `node scripts/build-locales.mjs` to regenerate
the synchronous `static/locales.js` bundle embedded in Papyrus. The JavaScript
gate runs the generator with `--check` and rejects a stale bundle.

English is the authoritative key and ICU-argument reference. Every other locale
is machine-translated pending native review; wording that is wrong or unnatural
is a bug. Earlier reviewers specifically flagged these values for attention:

- Spanish `peer.sections`: rendering of “peer-to-peer”.
- French `tool.mcp.unknown`: grammatical composition after “Utilisation de”.
- Korean `review.shareTitle`: honorific particle after an interpolated name.
- Russian `sources.copying` and `sources.copied`: count agreement.
- Russian `tool.mcp.unknown`: genitive composition after “Использование”.
- Every locale, `readerView.*` and `tool.set_reader_access` (issue #1513): the word for
  the people a document is sent to must match `share.recipients`, and “locked” must match
  the lock action.
