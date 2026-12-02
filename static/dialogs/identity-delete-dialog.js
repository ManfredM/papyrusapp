// GENERATED from design-system/dialogs/identity-delete-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerIdentityDelete(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("identity-delete-dialog", function renderIdentityDelete(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const facts = [[copy.identity || "Identity", model.name || "—"], [copy.fingerprint || "Fingerprint", ui.Signal.fingerprint({ document: ui.document, value: model.fingerprint || "—", label: copy.fingerprint || "Fingerprint", full: true })], ...(model.state ? [[copy.state || "State", model.state]] : []), ...(model.facts || [])];
    return ui.shell({
      id: "identity-delete-dialog",
      eyebrow: copy.eyebrow || "Identity",
      title: model.title || copy.title || "Delete retired identity?",
      feedback: model.feedback || null,
      content: [
        ui.facts(facts, { density: "compact" }),
        ui.notice({ id: "identity-delete-warning", title: copy.cardTitle || "Permanent deletion", detail: copy.cardSupporting || "This removes the local identity, its keys, documents, people, and settings from this Mac.", status: { text: copy.permanent || "Permanent", variant: "error" } }),
        ui.field(model.confirmLabel || copy.confirmLabel || "Type DELETE to confirm", "", copy.confirmHint || "This deliberate confirmation prevents accidental loss.", { autocomplete: "off", attributes: { autofocus: "", id: model.fieldIds?.confirm || "identity-delete-confirm", spellcheck: "false", "data-dialog-action": "confirmation" } }),
      ],
      actions: [ui.action("delete", copy.delete || "Delete identity", "danger-primary", true)],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
