(function registerConfirmationController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("confirm-overlay", function mountConfirmation(options) {
    const dialog = root.PapyrusSignalDialogs.render("confirm-overlay", options);
    root.PapyrusDialogControllers.bind(dialog, {
      ...options,
      actions: { cancel: function () { dialog.close?.(); }, ...(options.actions || {}) },
    });
    function cancel(event) {
      event?.preventDefault?.();
      const handler = dialog.__papyrusDialogActions?.cancel;
      if (typeof handler === "function") handler({ event, dialog, model: options.model || {} });
    }
    dialog.addEventListener("click", function (event) { if (event.target === dialog) cancel(event); });
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
