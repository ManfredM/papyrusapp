// GENERATED from design-system/dialogs/identity-new-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-396 / DET-PAP-396 (issue #1481): New identity is its own Dialog.
// Its only question is the name; Create waits for a name that is not blank.
(function registerIdentityNew(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("identity-new-dialog", function renderIdentityNew(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const name = String(model.name || "");
    const busy = Boolean(model.busy);
    return ui.shell({
      id: "identity-new-dialog",
      title: copy.title || "New identity",
      caption: copy.caption || "Creates a separate signing identity, document space, and People list.",
      feedback: model.feedback || null,
      content: [ui.field(copy.name || "Name for a new identity", name, copy.nameSupporting || "Names are labels on this device only.", {
        autocomplete: "off",
        attributes: { "data-dialog-action": "new-identity-name", "data-identity-new-name": "" },
      })],
      actions: [
        ui.action("cancel", copy.cancel || "Cancel", "quiet", busy),
        ui.action("create-identity", copy.create || "Create identity", "primary", busy || !name.trim()),
      ],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
