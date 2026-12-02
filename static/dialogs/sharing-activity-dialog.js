// GENERATED from design-system/dialogs/sharing-activity-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerSharingActivity(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("sharing-activity-dialog", function renderActivity(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {}; const entries = model.entries || model.activities || [];
    function trailing(entry) {
      const nodes = [];
      if (entry.cancelable) nodes.push(ui.action("cancel", copy.cancel || "Cancel", "quiet", model.busy, { "data-activity-id": entry.id }));
      if (entry.retry || entry.retryable) nodes.push(ui.action("retry", copy.retry || "Retry", "secondary", model.busy, { "data-activity-id": entry.id, "data-recipient-identity": entry.identity }));
      if (!nodes.length) return null;
      return ui.Signal.actionGroup({ document: ui.document, actions: nodes, className: "list-item__actions" });
    }
    const rows = entries.map((entry, index) => {
      const facts = entry.facts && entry.facts.length ? ui.facts(entry.facts, { density: "compact" }) : null;
      return { id: entry.id || `activity-${index}`, title: entry.title || [entry.recipient, entry.kind, entry.version != null ? `${copy.version || "Version"} ${entry.version}` : null].filter(Boolean).join(" · "), detail: entry.detail, content: [facts, trailing(entry)].filter(Boolean), status: entry.status ? { text: entry.status, variant: entry.variant || "outline" } : null };
    });
    const activity = ui.recordSection(copy.activity || "Outgoing activity", rows, { title: copy.empty || "Nothing is going out", supporting: copy.emptySupporting || "Connection requests, documents, comments, and accepted invitations will appear here." }, { appearance: "flush", count: entries.length });
    return ui.shell({ id: "sharing-activity-dialog", eyebrow: copy.eyebrow || "Sharing activity", title: model.documentTitle || copy.title || "Outgoing work", caption: copy.caption || "Papyrus keeps trying in the background and reports each recipient honestly.", feedback: model.feedback || null, content: [activity], actions: entries.some((entry) => entry.retry || entry.retryable) ? [ui.action("retry-failed", copy.retryFailed || copy.retryAll || "Retry all unsettled", "primary", model.busy)] : [] });
  });
})(typeof window !== "undefined" ? window : globalThis);
