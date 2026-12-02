// GENERATED from design-system/dialogs/copy-to-identity-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerCopyToIdentity(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("copy-to-identity-dialog", function renderCopyToIdentity(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};

    if (model.result) {
      const result = ui.notice({
        id: "copy-to-identity-result",
        title: model.result.title,
        detail: (copy.completeDetail || "Now belongs to {identity}. The original stays with {source}.")
          .replace("{identity}", model.result.identityName)
          .replace("{source}", model.sourceIdentityName),
        status: { text: copy.copied || "Copied", variant: "success" },
      });
      return ui.shell({
        id: "copy-to-identity-dialog",
        eyebrow: copy.eyebrow || "Document",
        title: copy.completeTitle || "Document copied",
        caption: model.documentTitle || "",
        feedback: model.feedback || null,
        content: [result],
        actions: [
          ui.action("stay-here", copy.stay || "Stay here"),
          ui.action("switch-and-open", copy.switchAndOpen || "Switch and open copy", "primary"),
        ],
      });
    }

    const identities = (model.identities || []).filter((identity) => !identity.active);
    const targets = identities.map((identity) => ({
      id: `copy-target-${identity.fingerprint}`,
      title: identity.displayName,
      detail: ui.Signal.fingerprint({
        document: ui.document,
        value: identity.fingerprint,
        label: `${identity.displayName} identity fingerprint`,
        full: true,
      }),
      status: identity.fingerprint === model.targetFingerprint
        ? { text: copy.selected || "Selected", variant: "success" }
        : null,
      // REQ-PAP-346: selected targets keep their control anatomy while busy.
      interactive: true,
      disabled: Boolean(model.busy),
      selected: identity.fingerprint === model.targetFingerprint,
      attributes: {
        "data-dialog-action": "select-identity",
        "data-target-fingerprint": identity.fingerprint,
        "aria-current": identity.fingerprint === model.targetFingerprint ? "true" : "false",
      },
    }));
    const boundary = ui.notice({
      id: "copy-to-identity-boundary",
      title: copy.boundaryTitle || "The original stays where it is",
      detail: (copy.boundaryDetail || "This creates an independent copy owned by the identity you choose. “{document}” stays with {source}.")
        .replace("{document}", model.documentTitle || copy.thisDocument || "This document")
        .replace("{source}", model.sourceIdentityName || "the current identity"),
    });
    const targetList = ui.recordSection(
      copy.destination || "Choose the identity for the copy",
      targets,
      { title: copy.noTargets || "No other identity is available", supporting: copy.noTargetsSupporting || "Create or restore another identity before copying this document." },
      { appearance: "flush", count: targets.length, countLabel: (copy.count || "{count} available identities").replace("{count}", targets.length) },
    );
    const content = [boundary, targetList];
    if (model.immutable) {
      content.push(ui.notice({
        id: "copy-to-identity-immutable-note",
        title: copy.immutableTitle || "The received version stays immutable",
        detail: copy.immutableDetail || "Papyrus copies the exact signed artifact and its provenance. Create an editable clone separately if you want to change it.",
      }));
    }
    if (model.shared) {
      content.push(ui.notice({
        id: "copy-to-identity-shared-caution",
        title: copy.sharedTitle || "Existing sharing stays with the original",
        detail: copy.sharedDetail || "Any published or shared version stays unchanged. The copy starts without its sharing history or recipients.",
        status: { text: copy.caution || "Check before copying", variant: "caution" },
      }));
    }
    return ui.shell({
      id: "copy-to-identity-dialog",
      eyebrow: copy.eyebrow || "Document",
      title: copy.title || "Copy to another identity",
      caption: model.documentTitle || "",
      feedback: model.feedback || null,
      content,
      actions: [ui.action("copy-document", copy.action || "Copy document", "primary", !model.targetFingerprint || Boolean(model.busy))],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
