(function registerIdentityRetireController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("identity-retire-dialog", function mountIdentityRetire(options) {
    const dialog = root.PapyrusSignalDialogs.render("identity-retire-dialog", options);
    const confirm = dialog.querySelector('[data-dialog-action="confirmation"]');
    const loss = dialog.querySelector('[data-dialog-action="loss"]');
    const backup = dialog.querySelector('[data-dialog-action="backup-file"]');
    const code = dialog.querySelector('[data-dialog-action="backup-code"]');
    const check = dialog.querySelector('[data-dialog-action="check-backup"]');
    const retire = dialog.querySelector('[data-dialog-action="retire"]');
    const controllerOptions = {
      ...options,
      actions: {
        ...(options.actions || {}),
        "choose-backup": function chooseBackup() { backup?.click(); },
      },
    };
    root.PapyrusDialogControllers.bind(dialog, controllerOptions);
    function reflectValidity() {
      const exactConfirm = String(confirm?.value || "") === "UNDERSTOOD";
      const continuity = Boolean(options.model?.backupVerified) || String(loss?.value || "") === "LOSE CONTINUITY";
      options.Signal.button.configure(check, { disabled: !backup?.files?.[0] || !String(code?.value || "").trim() || Boolean(options.model?.busy) });
      options.Signal.button.configure(retire, { disabled: !exactConfirm || !continuity || Boolean(options.model?.busy) });
    }
    for (const field of [confirm, loss, backup, code]) {
      field?.addEventListener(field === backup ? "change" : "input", reflectValidity);
    }
    reflectValidity();
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
