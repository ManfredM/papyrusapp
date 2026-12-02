// GENERATED from design-system/dialogs/export-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerExport(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("export-dialog", function renderExport(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const failed = Boolean(model.failure) || options.state === "Failed";
    return ui.shell({
      id: "export-dialog",
      eyebrow: copy.eyebrow || "Maintained copy",
      title: copy.title || "Signed copy",
      feedback: model.feedback || null,
      content: [
        ui.notice({ id: "export-status", title: failed ? (copy.notUpdated || "Not updated") : (copy.upToDate || "Up to date"), detail: failed ? model.failure : (copy.body || "Papyrus updates this same signed file after each new publication."), status: { text: failed ? (copy.failed || "Failed") : (copy.current || "Current"), variant: failed ? "error" : "success" } }),
        ui.facts([[copy.file || "File", model.file || "—"], [copy.folder || "Folder", model.folder || "—"], [copy.version || "Version", model.version || "—"]], { density: "compact" }),
        ui.notice({ id: "export-recovery", title: failed ? (copy.repoint || "Choose a different folder…") : (copy.stop || "Stop keeping it up to date"), detail: failed ? (copy.failureRecovery || model.failure) : (copy.stopNote || "Stopping leaves the existing file in its folder.") }),
      ],
      actions: [
        ui.action("stop", copy.stop || "Stop keeping it up to date", "danger-secondary"),
        ui.action("repoint", copy.repoint || "Choose a different folder…", "primary"),
      ],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
