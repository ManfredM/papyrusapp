(function registerPeopleDialogController(root) {
  "use strict";
  function bindEditable(dialog, options, node) {
    const Signal = options.Signal || root.PapyrusSignal;
    const action = node.dataset.dialogAction;
    const handler = options.actions?.[action];
    if (typeof handler !== "function" || !Signal || typeof Signal.editableLabel.bind !== "function") return;
    const copy = (options.model && options.model.copy) || {};
    Signal.editableLabel.bind(node, {
      document: options.document,
      kind: action === "rename-identity" ? "identity" : "peer",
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
  root.PapyrusDialogControllers.register("people-dialog", function mountPeopleDialog(options) {
    const dialog = root.PapyrusSignalDialogs.render("people-dialog", options);
    for (const node of dialog.querySelectorAll(".editable-label[data-dialog-action]")) {
      bindEditable(dialog, options, node);
    }
    for (const row of dialog.querySelectorAll('[role="button"][data-dialog-action="select-person"]')) {
      row.addEventListener("keydown", function openPersonFromKeyboard(event) {
        if (event.target !== row || (event.key !== "Enter" && event.key !== " ")) return;
        event.preventDefault();
        row.click();
      });
    }
    return root.PapyrusDialogControllers.bind(dialog, options);
  });
})(typeof window !== "undefined" ? window : globalThis);
