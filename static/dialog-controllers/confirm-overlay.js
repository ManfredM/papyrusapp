(function registerConfirmationController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("confirm-overlay", function mountConfirmation(options) {
    const dialog = root.PapyrusSignalDialogs.render("confirm-overlay", options);
    root.PapyrusDialogControllers.bind(dialog, {
      ...options,
      actions: { cancel: function (context) { (context?.dialog || dialog).close?.(); }, ...(options.actions || {}) },
    });
    function cancel(event) {
      event?.preventDefault?.();
      const owner = event?.currentTarget || dialog;
      const handler = owner.__papyrusDialogActions?.cancel;
      if (typeof handler === "function") handler({ event, dialog: owner, model: owner.__papyrusDialogModel || options.model || {} });
    }
    dialog.addEventListener("click", function (event) {
      const owner = event?.currentTarget || dialog;
      if (event.target === owner) cancel(event);
    });
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
