(function registerRedeemDialogController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("redeem-dialog", function mountRedeemDialog(options) {
    const dialog = root.PapyrusSignalDialogs.render("redeem-dialog", options);
    root.PapyrusDialogControllers.bind(dialog, options);
    const invitation = dialog.querySelector('[data-dialog-action="invitation"]');
    const actions = Array.from(dialog.querySelectorAll('[data-dialog-action="accept-invite"]'));
    function reflectValidity() {
      const disabled = !String(invitation?.value || "").trim() || Boolean(options.model?.busy);
      for (const action of actions) options.Signal.button.configure(action, { disabled });
    }
    invitation?.addEventListener("input", reflectValidity);
    reflectValidity();
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
