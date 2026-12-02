// GENERATED from design-system/dialogs/export-offer-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerExportOffer(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("export-offer-dialog", function renderExportOffer(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    const facts = (model.facts || []).length ? model.facts : [[copy.fileLabel || "File", model.file || "—"], [copy.folderLabel || "Folder", model.folder || "—"], [copy.formatLabel || "Format", copy.format || "Self-contained signed HTML"], [copy.statusLabel || "Status", copy.complete || "Saved"]];
    return ui.shell({ id: "export-offer-dialog", eyebrow: copy.eyebrow || "Maintained copy", title: copy.title || "Keep this signed copy up to date?", caption: copy.caption, content: [
      ui.facts(facts, { density: "compact" }),
      ui.notice({ id: "maintained-copy-summary", title: copy.cardTitle || copy.saved || "The signed file is already saved", detail: copy.supporting || "Choose whether later publications should update that same local file.", status: { text: copy.optional || "Optional", variant: "info" } }),
    ], actions: [ui.action("decline", copy.decline || "Don’t ask again", "danger-secondary"), ui.action("not-now", copy.notNow || "Not now"), ui.action("accept", copy.accept || "Keep up to date", "primary")] });
  });
})(typeof window !== "undefined" ? window : globalThis);
