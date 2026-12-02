// Papyrus header streaming lock (UT-PAP-106 / DET-PAP-092 / REQ-PAP-120).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusHeaderLock = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Record each control's current disabled state and disable them all.
  // Pure over the passed objects' `disabled` property, so callers own the
  // control list and any wrapper refresh (cselect triggers mirror their select).
  function acquire(controls) {
    return controls.map(control => {
      const was = !!control.disabled;
      control.disabled = true;
      return was;
    });
  }

  // Restore each control's recorded state. A missing or short snapshot entry
  // restores to enabled: a lost snapshot must never leave the header dead.
  function release(controls, snapshot) {
    controls.forEach((control, index) => {
      control.disabled = !!(snapshot && snapshot[index]);
    });
  }

  return { acquire, release };
});
