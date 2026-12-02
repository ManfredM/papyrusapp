// GENERATED from design-system/dialogs/identity-retire-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerIdentityRetire(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("identity-retire-dialog", function renderIdentityRetire(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const file = ui.Signal.field({ document: ui.document, type: "file", attributes: { id: model.fieldIds?.backupFile || "identity-retire-backup-file", accept: "application/json,.json", "data-dialog-action": "backup-file" } });
    file.hidden = true;
    const code = ui.Signal.field({ document: ui.document, type: "text", autocomplete: "off", attributes: { id: model.fieldIds?.backupCode || "identity-retire-backup-code", spellcheck: "false", "data-dialog-action": "backup-code" } });
    const facts = [...(model.name ? [[copy.identity || "Identity", model.name]] : []), [copy.fingerprint || "Fingerprint", ui.Signal.fingerprint({ document: ui.document, value: model.fingerprint || "—", label: copy.fingerprint || "Fingerprint", full: true })], ...(model.facts || [])];
    const recovery = ui.recordSection(copy.recoveryTitle || "Recovery proof", [{ id: "identity-retire-recovery", title: model.backupVerified ? (copy.verified || "Backup checked") : (copy.chooseBackupTitle || "Choose and verify a backup"), detail: copy.recoverySupporting || "Choose an encrypted identity backup, enter its recovery code, then check it before retirement.", status: { text: model.backupStatus || copy.noBackup || "No backup selected", variant: model.backupVerified ? "success" : "caution" }, content: [file, ui.Signal.fieldGroup({ document: ui.document, label: copy.recoveryCode || "Recovery code", control: code })], trailing: ui.Signal.actionGroup({ document: ui.document, actions: [ui.action("choose-backup", copy.chooseBackup || "Choose backup"), ui.action("check-backup", copy.checkBackup || "Check backup", "primary", !model.backupSelected || !model.backupCode || Boolean(model.busy))] }) }], null, { appearance: "flush" });
    if (model.fieldIds?.recoveryCard) recovery.id = model.fieldIds.recoveryCard;
    return ui.shell({
      id: "identity-retire-dialog",
      eyebrow: copy.eyebrow || "Identity",
      title: model.title || copy.title || "Retire identity?",
      feedback: model.feedback || null,
      content: [
        ui.facts(facts, { density: "compact" }),
        ui.notice({ id: "identity-retire-warning", title: copy.warningTitle || "Receiving stops immediately", detail: copy.warning || "The identity cannot be selected again unless continuity can be restored.", status: { text: copy.caution || "Permanent", variant: "error" } }),
        ui.field(model.confirmLabel || copy.confirmLabel || "Type UNDERSTOOD", model.confirmation || "", copy.confirmHint || "Retirement remains unavailable until the exact word is entered.", { autocomplete: "off", attributes: { autofocus: "", id: model.fieldIds?.confirm || "identity-retire-confirm", spellcheck: "false", "data-dialog-action": "confirmation" } }),
        recovery,
        ui.recordSection(copy.lossTitle || "Continue without recovery", [{ id: "identity-retire-continuity-loss", title: copy.lossChoiceTitle || "Retire without a recovery path", detail: copy.lossSupporting || "Use this only when no recoverable backup exists.", status: { text: copy.caution || "Permanent", variant: "caution" }, content: ui.field(copy.lossLabel || "Type LOSE CONTINUITY", model.loss || "", copy.lossHint || "This permanently accepts continuity loss.", { autocomplete: "off", attributes: { id: model.fieldIds?.loss || "identity-retire-loss", spellcheck: "false", "data-dialog-action": "loss" } }) }], null, { appearance: "flush" }),
      ],
      actions: [ui.action("retire", copy.retire || "Retire identity", "danger-primary", model.confirmation !== "UNDERSTOOD" || (!model.backupVerified && model.loss !== "LOSE CONTINUITY") || Boolean(model.busy))],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
