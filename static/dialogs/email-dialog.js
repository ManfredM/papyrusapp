// GENERATED from design-system/dialogs/email-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerEmailDialog(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("email-dialog", function renderEmailDialog(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const busy = Boolean(model.busy);
    const state = options.state || "";
    const feedback = model.feedback || (state === "Copied"
      ? { text: copy.copiedFeedback || "Formatted email copied. Paste it into Gmail web or any mail app.", variant: "success" }
      : state === "Error"
        ? { text: copy.errorFeedback || "Could not prepare the email.", variant: "error" }
        : null);

    return ui.shell({
      id: "email-dialog",
      eyebrow: copy.eyebrow || "Email",
      title: copy.title || "Send by email",
      caption: model.documentTitle || "",
      feedback,
      content: [
        ui.notice({
          id: "email-option-copy",
          title: copy.copyTitle || "Copy formatted email",
          detail: copy.copyDetail || "Copy this document with email-safe styling so you can paste it directly into Gmail web, Outlook web, or any mail app. Does not publish a signed version.",
          status: { text: copy.webmailBadge || "Best for Gmail web", variant: "info" },
          actions: [ui.action("copy-formatted", copy.copyAction || "Copy formatted email", "primary", busy)],
        }),
        ui.notice({
          id: "email-option-draft",
          title: copy.draftTitle || "Open formatted draft (.eml)",
          detail: copy.draftDetail || "Prepare a formatted email with embedded images and the signed document attached, then open it in Apple Mail, Outlook, or Thunderbird. Publishes a signed version locally if needed.",
          actions: [ui.action("open-draft", copy.draftAction || "Open formatted draft (.eml)", "secondary", busy)],
        }),
        ui.notice({
          id: "email-option-signed",
          title: copy.signedTitle || "Attach signed document",
          detail: copy.signedDetail || "Publish a verifiable signed version locally and attach the full interactive HTML file to a new message in your mail app.",
          actions: [ui.action("attach-signed", copy.signedAction || "Attach signed document", "secondary", busy)],
        }),
      ],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
