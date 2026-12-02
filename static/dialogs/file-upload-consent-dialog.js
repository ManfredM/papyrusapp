// GENERATED from design-system/dialogs/file-upload-consent-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerUploadConsent(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("file-upload-consent-dialog", function renderUploadConsent(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    return ui.shell({
      id: "file-upload-consent-dialog",
      eyebrow: copy.eyebrow || "External upload",
      title: model.title || copy.title || "Allow external upload?",
      content: [
        ui.facts([
          [copy.fileLabel || "File", model.file || "", model.fieldIds?.file],
          [copy.sizeLabel || "Size", model.size || "", model.fieldIds?.size],
          [copy.providerLabel || "Provider", model.provider || "", model.fieldIds?.provider],
          [copy.purposeLabel || "Purpose", model.purpose || "", model.fieldIds?.purpose],
        ], { density: "compact" }),
        ui.notice({ id: "upload-boundary", title: copy.boundaryTitle || "Provider boundary", detail: copy.boundarySupporting || "The provider receives the file under its own retention and privacy terms.", status: { text: copy.badge || "External", variant: "caution" } }),
      ],
      actions: [
        ui.action("deny", copy.deny || "Don’t upload", "secondary", false, { id: model.actionIds?.deny }),
        ui.action("file", copy.fileAction || "Upload this file", "secondary", false, { id: model.actionIds?.file }),
        ui.action("turn", copy.turn || "Allow all files this turn", "secondary", false, { id: model.actionIds?.turn }),
        ui.action("chat", copy.chat || "Always allow for chat", "primary", false, { id: model.actionIds?.chat }),
      ],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
