// GENERATED from design-system/dialogs/ask-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerAsk(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("ask-dialog", function renderAsk(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    return ui.shell({ id: "ask-dialog", eyebrow: copy.eyebrow || "Connection request", title: model.title || copy.title || (model.targetName ? (copy.askNamed || "Ask {name} to connect").replace("{name}", model.targetName) : (copy.askTitle || "Ask to connect")), caption: model.caption || copy.caption || "The recipient may allow short requests from people not yet connected.", feedback: model.feedback || null, content: [
      ui.field(copy.note || "Short note (optional)", model.note ?? "", copy.noteSupporting || "140 characters maximum · no document content is included.", { tagName: "textarea", rows: 3, placeholder: copy.notePlaceholder || "Where you met, or why you would like to connect", attributes: { autofocus: "", maxlength: "140", "data-dialog-field": "note", "data-dialog-action": "note" } }),
      ui.notice({ id: "request-boundary", title: copy.warningTitle || "A reply is not guaranteed", detail: copy.warning || "The recipient may decline or never receive the request. Papyrus cannot distinguish refusal from no answer.", status: { text: copy.caution || "Caution", variant: "caution" } }),
    ], actions: [ui.action("send", copy.send || "Send request", "primary", Boolean(model.busy))] });
  });
})(typeof window !== "undefined" ? window : globalThis);
