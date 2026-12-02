// Papyrus — pure owned-identity row and gesture projections (DET-PAP-187).
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusIdentityPresentation = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  function shortFingerprint(value) {
    const fingerprint = String(value || '');
    return fingerprint.length > 18
      ? fingerprint.slice(0, 8) + '…' + fingerprint.slice(-8)
      : fingerprint;
  }

  function fingerprintPresentation(value, options = {}) {
    const fingerprint = String(value || '');
    const full = options.full === true;
    const label = String(options.label || '').trim();
    if (!fingerprint) {
      return { text: '', fullFingerprint: '', tooltip: '', accessibleName: '', full };
    }
    return {
      text: full ? fingerprint : shortFingerprint(fingerprint),
      fullFingerprint: fingerprint,
      tooltip: label,
      accessibleName: label ? label + ': ' + fingerprint : fingerprint,
      full,
    };
  }

  function applyFingerprint(element, value, options = {}) {
    if (!element) return null;
    const view = fingerprintPresentation(value, options);
    if (!view.fullFingerprint) {
      element.classList.add('identity-fingerprint');
      element.classList.remove('identity-fingerprint--full');
      element.textContent = '';
      element.removeAttribute('data-info-tooltip');
      element.removeAttribute('aria-label');
      element.removeAttribute('tabindex');
      return view;
    }
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    const canonical = Signal.fingerprint({
      document: options.document || element.ownerDocument,
      value: view.fullFingerprint,
      full: view.full,
      label: view.tooltip || 'Identity fingerprint',
      accessibleName: view.accessibleName,
      tooltip: view.tooltip || null,
    });
    element.classList.add('identity-fingerprint');
    element.classList.toggle
      ? element.classList.toggle('identity-fingerprint--full', canonical.classList.contains('identity-fingerprint--full'))
      : (canonical.classList.contains('identity-fingerprint--full')
        ? element.classList.add('identity-fingerprint--full')
        : element.classList.remove('identity-fingerprint--full'));
    element.textContent = canonical.textContent;
    element.setAttribute('aria-label', canonical.getAttribute('aria-label'));
    element.setAttribute('tabindex', canonical.getAttribute('tabindex'));
    const tooltip = canonical.getAttribute('data-info-tooltip');
    if (tooltip) element.setAttribute('data-info-tooltip', tooltip);
    else element.removeAttribute('data-info-tooltip');
    return view;
  }

  function identityPresentation(profile = {}) {
    const retired = profile.lifecycle === 'retired' || profile.retired === true;
    const active = !retired && profile.active === true;
    const state = retired ? 'retired' : (active ? 'active' : 'inactive');
    return {
      state,
      shortFingerprint: shortFingerprint(profile.fingerprint),
      fullFingerprint: String(profile.fingerprint || ''),
      canSelect: state === 'inactive',
      canRetire: state === 'inactive',
      canDelete: state === 'retired',
      canBackup: state !== 'retired' || profile.backup_available === true,
      receives: active || profile.background_reception === true,
    };
  }

  function identityTabScrollState({ scrollWidth = 0, clientWidth = 0, logicalScroll = 0 } = {}) {
    const max = Math.max(0, Number(scrollWidth) - Number(clientWidth));
    const position = Math.max(0, Math.min(max, Number(logicalScroll) || 0));
    const overflow = max > 1;
    const atStart = !overflow || position <= 1;
    const atEnd = !overflow || position >= max - 1;
    return { overflow, atStart, atEnd, showStart: overflow && !atStart, showEnd: overflow && !atEnd };
  }

  function identityGesture(dx, dy, commit = 96, intent = 8) {
    const x = Number(dx) || 0;
    const y = Number(dy) || 0;
    if (Math.max(Math.abs(x), Math.abs(y)) < intent) return 'ignore';
    if (Math.abs(y) >= Math.abs(x)) return 'scroll';
    if (x > -commit) return 'reset';
    return 'reveal';
  }

  return {
    shortFingerprint, fingerprintPresentation, applyFingerprint,
    identityPresentation, identityTabScrollState, identityGesture,
  };
});
