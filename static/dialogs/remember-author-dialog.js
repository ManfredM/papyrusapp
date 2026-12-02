// GENERATED from design-system/dialogs/remember-author-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerRememberAuthor(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("remember-author-dialog", function renderRememberAuthor(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    return ui.shell({ id: "remember-author-dialog", eyebrow: copy.eyebrow || "People", title: copy.title || "Remember verified author", caption: model.documentTitle ? `${copy.fromDocument || "From"} “${model.documentTitle}”` : (copy.caption || "From imported signed document"), content: [
      ui.notice({ id: "verified-author", title: model.authorName || copy.verifiedAuthor || "Verified author", detail: copy.supporting || "Remembering stores the verified author locally. It does not create a document-sharing connection.", status: { text: copy.verified || "Verified", variant: "success" } }),
      ui.facts(model.facts || [], { density: "compact" }),
      ui.field(copy.name || "Name in People", model.localName || model.authorName || "", copy.nameSupporting || "You can change this local label later.", { attributes: { autofocus: "", "data-dialog-field": "local-name", "data-dialog-action": "local-name" } }),
    ], actions: [ui.action("remember", copy.remember || "Remember author", "primary", Boolean(model.busy))] });
  });
})(typeof window !== "undefined" ? window : globalThis);
