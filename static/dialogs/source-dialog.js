// GENERATED from design-system/dialogs/source-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerSourceDialog(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("source-dialog", function renderSource(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    const sources = Array.isArray(model.sources) ? model.sources : [];
    const add = ui.action("add-folder", copy.addFolder || "Add folders or files", "primary");
    const items = sources.map((source) => { const remove = ui.action("remove", copy.remove || "Remove", "danger-primary", false, { "data-source-id": source.id }); return { id: `source-list-item-${source.id}`, title: source.title, detail: source.detail, status: { text: source.status || copy.file || "File", variant: source.variant || (source.kind === "folder" ? "info" : "outline") }, leading: source.leading || ui.Signal.materialIcon({ document: ui.document, symbol: source.symbol || "description", size: 40 }), trailingActions: remove, listAttributes: { "data-source-id": source.id } }; });
    const list = ui.recordSection(copy.sources || "Attached sources", items, sources.length ? null : { title: copy.emptyTitle || "No sources attached", supporting: copy.emptySupporting || "Attach a file or folder when this conversation needs local context.", actions: add }, { appearance: "flush", count: sources.length });
    return ui.shell({ id: "source-dialog", eyebrow: copy.eyebrow || "Conversation sources", title: copy.title || "Chat context", caption: (model.conversationTitle ? model.conversationTitle + " · " : "") + (copy.caption || "Papyrus reads only the sources listed here. The model can request bounded reads; removing a source leaves its original unchanged."), feedback: model.feedback || null, content: [list], actions: sources.length ? [ui.action("remove-all", copy.removeAll || "Remove all", "danger-secondary"), add] : [] });
  });
})(typeof window !== "undefined" ? window : globalThis);
