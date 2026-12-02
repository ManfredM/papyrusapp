// GENERATED from design-system/dialogs/model-load-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerModelLoad(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("model-load-dialog", function renderModelLoad(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {}; const failed = options.state === "Failed" || model.failed === true || model.stage === "Failed";
    const progress = failed ? null : ui.Signal.progress({ document: ui.document, label: model.progressLabel || copy.progressLabel || "Preparing local model", variant: "live" });
    if (progress && model.progressId) progress.id = model.progressId;
    const failedDetail = model.error || model.feedback?.text || copy.failedSupporting || "Papyrus stopped preparing this model.";
    const status = ui.notice({ id: "model-load-status", attributes: { "data-model-load-status": "" }, title: failed ? (copy.failedTitle || "Local model could not be prepared") : (model.cardTitle || copy.cardTitle || "Preparing local model"), detail: failed ? failedDetail : (model.supporting || copy.supporting || "Papyrus reports only progress the model SDK actually exposes."), status: { text: failed ? (copy.failed || "Failed") : (copy.working || "Working"), variant: failed ? "error" : "live" }, content: progress });
    if (model.supportingId) status.querySelector(".card__supporting").id = model.supportingId;
    const feedback = failed && model.feedback?.text === failedDetail ? null : (model.feedback || null);
    return ui.shell({ id: "model-load-dialog", eyebrow: copy.eyebrow || "Local AI", title: failed ? (model.failedDialogTitle || copy.failedDialogTitle || "Local model unavailable") : (model.title || copy.title || "Preparing the local model"), feedback, content: [
      status,
      ui.facts([[copy.stage || "Stage", model.stage || (failed ? (copy.failed || "Failed") : (copy.stageDefault || "Checking the local model cache")), model.fieldIds?.stage], ...(model.downloaded == null || failed ? [] : [[copy.downloaded || "Downloaded", model.downloaded, model.fieldIds?.downloaded]]), ...(model.remaining == null || failed ? [] : [[copy.remaining || "Remaining", model.remaining, model.fieldIds?.remaining]]), [copy.storage || "Storage", model.storage || copy.unknown || "Unknown", model.fieldIds?.storage], [copy.memory || "Memory", model.memory || copy.memoryUnknown || "Unknown for this model", model.fieldIds?.memory], [copy.elapsed || "Elapsed", model.elapsed || "0:00", model.fieldIds?.elapsed]], { density: "compact" }),
    ], actions: [ui.action("stop", failed ? (copy.failedAction || "Close") : (copy.stop || "Stop"), failed ? "secondary" : "danger-secondary", Boolean(model.busy), { id: model.stopId })] });
  });
})(typeof window !== "undefined" ? window : globalThis);
