// GENERATED from design-system/dialogs/author-verification-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerAuthorVerification(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("author-verification-dialog", function renderAuthorVerification(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {}; const phase = model.phase || "checking"; const checking = phase === "checking"; const failed = phase === "failed" || phase === "unsupported"; const known = phase === "verified" && model.known === true; const name = model.authorName || ""; const documentTitle = model.documentTitle || model.fileName || "";
    const actions = checking ? [] : failed ? [ui.action("choose-another", copy.chooseAnother || "Choose another document", "primary", model.busy)] : known ? [ui.action("import", copy.import || "Import document", "primary", model.busy)] : [ui.action("import", copy.import || "Import document", "secondary", model.busy), ui.action("import-peer", copy.importPeer || "Import and remember author", "primary", model.busy)];
    const phaseTitle = checking ? (copy.checkingCard || "Checking signature") : failed ? (copy.blockedCard || "Verification failed") : `${known ? (copy.verifiedAuthor || "Verified author") : (copy.verifiedNewAuthor || "Verified new author")}${name ? ` · ${name}` : ""}`;
    const phaseDetail = checking ? (copy.checkingSupporting || "Papyrus is checking the signed bytes before import.") : failed ? (copy.failedSupporting || "Nothing has been imported or remembered.") : known ? (copy.verifiedSupporting || "Importing stores this signed document in your library.") : (copy.rememberSupporting || "Remembering adds this verified signing identity to People. It does not set up document exchange.");
    const phaseStatus = { text: checking ? (copy.checkingBadge || "Checking") : failed ? (copy.unverified || "Unverified") : (copy.verified || "Verified"), variant: checking ? "live" : failed ? "error" : "success" };
    const visibleFacts = (model.facts || []).length ? model.facts : [
      [copy.fileLabel || "File", model.fileName || "—"],
      [copy.documentLabel || "Document", documentTitle || "—"],
      ...(!checking && !failed ? [[copy.authorLabel || "Author", name || copy.unknownAuthor || "Unknown"]] : []),
      ...(model.signed ? [[copy.signedLabel || "Signed", model.signed]] : []),
    ];
    const technical = !checking && !failed && (model.technicalFacts || []).length
      ? ui.recordSection(copy.technical || "Technical verification", model.technicalFacts.map(([label, value], index) => ({ id: `technical-${index}`, title: label, detail: value })), null, { appearance: "flush" })
      : null;
    return ui.shell({ id: "author-verification-dialog", eyebrow: copy.eyebrow || "Trust", title: checking ? (copy.checkingTitle || "Checking signed document") : failed ? (copy.failedTitle || `Could not verify “${documentTitle}”`) : (copy.importTitle || `Import “${documentTitle}”?`), caption: checking ? (copy.checkingCaption || "Papyrus is verifying the selected signed document.") : failed ? (copy.failedCaption || "Papyrus cannot establish who signed this file.") : known ? (copy.knownCaption || `${name} is already remembered in People.`) : (copy.newCaption || "Choose separately whether to import the document and remember its verified author."), feedback: model.feedback || (failed ? { text: model.error || copy.failedFeedback || "The signature does not match this document.", kind: "error" } : checking ? { text: copy.checkingFeedback || "Verifying signature and document bytes…", kind: "live" } : null), content: [ui.notice({ id: "verification-status", title: phaseTitle, detail: phaseDetail, status: phaseStatus }), ui.facts(visibleFacts, { density: "compact" }), technical], actions });
  });
})(typeof window !== "undefined" ? window : globalThis);
