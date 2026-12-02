// GENERATED from design-system/dialogs/confirm-overlay.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerConfirmation(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("confirm-overlay", function renderConfirmation(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    // Issue #1140: the question is the Dialog title, stated once. The body is frameless Card
    // content; its own heading appears only when it adds something the title does not say.
    const title = model.title || copy.title || "Confirm this action";
    const cardTitle = model.cardTitle || copy.cardTitle || null;
    const warning = ui.notice({
      id: model.cardId || "confirmation-warning",
      title: cardTitle && cardTitle !== title ? cardTitle : null,
      detail: model.message || copy.requiresConfirmation || "This action requires confirmation.",
      status: model.showStatus !== false ? { text: copy.permanent || "Permanent", variant: model.surface || "error" } : null,
    });
    if (model.messageId) warning.querySelector(".card__supporting").id = model.messageId;
    const cancel = ui.action("cancel", model.cancelLabel || copy.cancel || "Cancel");
    const confirm = ui.action("confirm", model.confirmLabel || copy.confirm || "Continue", model.confirmVariant || "danger-primary");
    if (model.cancelId) cancel.id = model.cancelId;
    if (model.confirmId) confirm.id = model.confirmId;
    return ui.shell({
      id: "confirm-overlay",
      eyebrow: copy.eyebrow || "Confirm",
      title,
      content: [warning],
      actions: [cancel, confirm],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
