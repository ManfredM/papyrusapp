// GENERATED from design-system/dialogs/review-share-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerReviewShare(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("review-share-dialog", function renderReviewShare(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    const comments = model.comments || [];
    const recipientName = model.recipientName || "";
    const documentVersion = [model.documentTitle, model.version].filter(Boolean).join(" · ");
    const facts = model.facts || [
      [copy.document || "Document", documentVersion],
      [copy.identity || "Identity", ui.Signal.fingerprint({ document: ui.document, value: model.recipientIdentity || "—", label: copy.recipientFingerprint || "Recipient identity fingerprint", full: true })],
    ];
    return ui.shell({ id: "review-share-dialog", eyebrow: copy.eyebrow || "Review", title: model.title || copy.title || (recipientName ? (copy.shareWith || "Share comments with {name}").replace("{name}", recipientName) : (copy.shareTitle || "Share comments")), caption: model.recipientSupporting, content: [
      ui.recordSection(copy.comments || "Comments included", comments, { title: copy.noComments || "No comments", supporting: copy.noCommentsSupporting || "Add a comment before sharing this review." }, { appearance: "flush", count: comments.length }),
      ui.facts(facts, { density: "compact" }),
    ], actions: [ui.action("share", copy.share || "Share review", "primary", Boolean(model.busy))] });
  });
})(typeof window !== "undefined" ? window : globalThis);
