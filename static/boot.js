// REQ-PAP-003 / REQ-PAP-359 / UT-PAP-660 (issue #2008): pre-paint theme & palette bootstrap.
// Externalized from static/index.html so the document shell carries zero executable inline scripts.
try {
  var m = typeof localStorage !== 'undefined' ? localStorage.getItem('papyrus-mode') : null;
  if (m === 'light' || m === 'dark') document.documentElement.dataset.mode = m;
} catch { /* Default to OS preference when storage is unavailable. */ }
(function () {
  const query = new URLSearchParams(location.search);
  let selected = query.get('palette');
  if (!query.has('palette')) try { selected = localStorage.getItem('papyrus-library-palette'); } catch { /* Grey remains usable when storage is unavailable. */ }
  // Issue #1564: Blue is the third scheme; anything else keeps the grey fallback.
  document.documentElement.dataset.libraryPalette = ['classic', 'blue'].includes(selected) ? selected : 'grey';
  // Issue #1764: the tab icon follows the scheme; Blue has its own colours.
  const icon = document.querySelector('link[rel="icon"]');
  if (icon) icon.href = document.documentElement.dataset.libraryPalette === 'blue' ? '/favicon-blue.svg' : '/favicon.svg';
})();
