(function registerSettingsDialogController(root) {
  "use strict";
  // Issue #1143 / DET-PAP-275: API keys are edited in place. The provider being
  // edited gets focus, and its Save or Add stays disabled until a value is typed.
  root.PapyrusDialogControllers.register("settings-dialog", function mountSettingsDialog(options) {
    const dialog = root.PapyrusSignalDialogs.render("settings-dialog", options);
    const input = dialog.querySelector("[data-provider-key-input]");
    const record = input && input.closest("[data-dialog-record]");
    const commit = record && record.querySelector('[data-dialog-action="key-save"], [data-dialog-action="key-add"]');
    if (input && commit) {
      const updateAvailability = function () {
        options.Signal.button.configure(commit, { disabled: !input.value.trim() });
      };
      input.addEventListener("input", updateAvailability);
      updateAvailability();
      Promise.resolve().then(function () { input.focus(); });
    }
    // REQ-PAP-280 / DET-PAP-275 (issue #1395): typing in the library search re-renders the
    // page; keep the caret in the search Field so typing is never interrupted.
    const search = dialog.querySelector("[data-license-search]");
    const licenses = options.model && options.model.licenses;
    if (search && licenses && licenses.focusSearch) {
      Promise.resolve().then(function () {
        search.focus({ preventScroll: true });
        search.setSelectionRange(search.value.length, search.value.length);
      });
    }
    const usageFilter = dialog.querySelector("[data-usage-filter-scripts]");
    const usageModel = options.model && options.model.usage;
    if (usageFilter && usageModel && usageModel.focusFilter) {
      Promise.resolve().then(function () {
        usageFilter.focus({ preventScroll: true });
        usageFilter.setSelectionRange(usageFilter.value.length, usageFilter.value.length);
      });
    }
    return root.PapyrusDialogControllers.bind(dialog, options);
  });
})(typeof window !== "undefined" ? window : globalThis);
