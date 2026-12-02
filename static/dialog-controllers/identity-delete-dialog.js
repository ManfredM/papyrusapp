(function registerIdentityDeleteController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("identity-delete-dialog", function mountIdentityDelete(options) {
    const dialog = root.PapyrusSignalDialogs.render("identity-delete-dialog", options);
    root.PapyrusDialogControllers.bind(dialog, options);
    const field = dialog.querySelector('[data-dialog-action="confirmation"]');
    const action = dialog.querySelector('[data-dialog-action="delete"]');
    function reflectValidity() {
      options.Signal.button.configure(action, { disabled: String(field?.value || "").trim() !== String(options.model?.deleteWord || "DELETE") });
    }
    field?.addEventListener("input", reflectValidity);
    reflectValidity();
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
