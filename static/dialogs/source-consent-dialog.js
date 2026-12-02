// GENERATED from design-system/dialogs/source-consent-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerSourceConsent(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("source-consent-dialog", function renderSourceConsent(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    return ui.shell({
      id: "source-consent-dialog",
      eyebrow: copy.eyebrow || "Permission",
      title: copy.title || "Allow linked-folder access?",
      content: [
        ui.facts([
          [copy.linkLabel || "Link", model.link || "", model.fieldIds?.link],
          [copy.targetLabel || "Target", model.target || "", model.fieldIds?.target],
          [copy.scopeLabel || "Scope", model.scope || "", model.fieldIds?.scope],
        ], { density: "compact" }),
        ui.notice({ id: "source-access-boundary", title: copy.cardTitle || "Symbolic link leaves the attached folder", detail: copy.supporting || "Papyrus needs a separate decision before following this link.", status: { text: copy.badge || "Local", variant: "info" } }),
        ui.notice({ id: "source-access-duration", title: copy.durationTitle || "Choose the duration", detail: copy.durationSupporting || "Allow once applies only to this read. Always allow remembers this exact link target for this conversation." }),
      ],
      actions: [
        ui.action("deny", copy.deny || "Don’t allow", "secondary", false, { id: model.actionIds?.deny }),
        ui.action("once", copy.once || "Allow once", "secondary", false, { id: model.actionIds?.once }),
        ui.action("always", copy.always || "Always allow", "primary", false, { id: model.actionIds?.always }),
      ],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
