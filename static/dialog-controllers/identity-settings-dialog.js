// REQ-PAP-396 / DET-PAP-396 (issue #1481): Identity settings binds its
// editable title to the shared inline name editor, as People did.
(function registerIdentitySettingsDialogController(root) {
  "use strict";
  root.PapyrusDialogControllers.register("identity-settings-dialog", function mountIdentitySettingsDialog(options) {
    const dialog = root.PapyrusSignalDialogs.render("identity-settings-dialog", options);
    const Signal = options.Signal || root.PapyrusSignal;
    const handler = options.actions?.["rename-identity"];
    const copy = (options.model && options.model.copy) || {};
    for (const node of dialog.querySelectorAll('.editable-label[data-dialog-action="rename-identity"]')) {
      if (typeof handler !== "function" || !Signal || typeof Signal.editableLabel.bind !== "function") break;
      Signal.editableLabel.bind(node, {
        document: options.document,
        kind: "identity",
        maxLength: 80,
        tooltip: node.getAttribute("aria-description") || copy.editableHint,
        label: copy.editName,
        saveLabel: copy.saveName,
        busyLabel: copy.savingName,
        cancelLabel: copy.cancelEditing,
        emptyError: copy.emptyError,
        tooLongError: copy.tooLongError,
        onEdited: function (name) {
          const context = root.PapyrusDialogControllers.actionContext(dialog, options, node, null);
          return handler({ ...context, name });
        },
        onFinish: function (reason) { options.actions?.finishRename?.({ reason, dialog, node }); },
      });
    }
    return root.PapyrusDialogControllers.bind(dialog, options);
  });
})(typeof window !== "undefined" ? window : globalThis);
