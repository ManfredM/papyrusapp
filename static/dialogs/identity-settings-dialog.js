// GENERATED from design-system/dialogs/identity-settings-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-396 / DET-PAP-396 (issue #1481): Identity settings is its own
// Dialog for the identity People shows. Receiving, Safekeeping and Remove are
// List sections; the facts close it. An identity in use cannot be retired and
// only a retired identity can be deleted (static/identity-presentation.js).
(function registerIdentitySettings(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("identity-settings-dialog", function renderIdentitySettings(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const identity = model.identity || {};
    const name = identity.name || "";
    const busy = Boolean(model.busy);
    const fingerprintAttribute = { "data-identity-fingerprint": identity.fingerprint || "" };
    const toggle = (action, label, accessibleName, checked) => ui.Signal.switchControl({
      document: ui.document, label, labelClassName: "caption visually-hidden", accessibleName,
      checked: Boolean(checked), disabled: busy, attributes: { "data-dialog-action": action, ...fingerprintAttribute },
    });
    const title = ui.Signal.editableLabel({
      document: ui.document, text: name, typography: "lead", tagName: "span",
      attributes: { tabindex: "0", "aria-description": copy.editableHint || "Editable name.", "data-info-tooltip": copy.editableHint || "Editable name.", "data-dialog-action": "rename-identity", ...fingerprintAttribute },
    });
    const facts = ui.facts([
      [copy.fingerprint || "Identity fingerprint", ui.Signal.fingerprint({ document: ui.document, value: identity.fingerprint || "—", label: copy.fingerprint || "Identity fingerprint" })],
      [copy.documents || "Documents", identity.documentsText ?? (identity.documents == null ? "—" : String(identity.documents))],
      ...(identity.storageText ? [[copy.storage || "Storage", identity.storageText]] : []),
    ], { density: "compact", inset: true });
    const state = identity.active ? (copy.inUse || "In use") : identity.retired ? (copy.retired || "Retired") : (copy.notInUse || "Not in use");
    const content = [];
    if (identity.retired) {
      content.push(ui.recordSection(copy.remove || "Remove", [{
        id: "identity-delete",
        title: copy.deleteIdentity || "Delete permanently",
        detail: copy.deleteSupporting || "The identity's key, its documents, and its history are destroyed on this device. Only a backup made earlier can bring it back.",
        trailing: [ui.action("delete-identity", copy.deleteAction || "Delete", "danger-primary", busy, fingerprintAttribute)],
        setting: true,
      }], null, { appearance: "flush" }));
    } else {
      const receiving = [];
      // REQ-PAP-141 / DET-PAP-203: the identity in use always receives, but it
      // still sets its preference for the next time another identity is in use.
      receiving.push({
        id: "identity-reception",
        title: copy.keepReceiving || "Keep receiving when not active",
        detail: copy.keepReceivingSupporting || "This setting matters only while another identity is in use — the identity you are using always receives.",
        control: toggle("toggle-reception", copy.keepReceiving || "Keep receiving when not active", copy.keepReceiving || "Keep receiving when not active", identity.receives),
        setting: true,
      });
      receiving.push({
        id: "identity-requests",
        title: copy.requestsTitle || "Allow connection requests",
        detail: copy.requestsSupporting || "People you have not invited can ask. Every request still needs your approval.",
        control: toggle("toggle-accept-requests", copy.requestsTitle || "Allow connection requests", copy.acceptRequests || "Let people I have not met ask to connect", identity.acceptRequests),
        setting: true,
      });
      content.push(ui.recordSection(copy.receiving || "Receiving", receiving, null, { appearance: "flush" }));
      const keeping = [];
      if (identity.canBackup !== false) keeping.push({
        id: "identity-backup",
        title: copy.backup || "Back up identity",
        detail: copy.backupSupporting || "Keep a copy of this identity.",
        trailing: [ui.action("backup-identity", copy.backupAction || "Back up", "secondary", busy, fingerprintAttribute)],
        setting: true,
      });
      content.push(ui.recordSection(copy.safekeeping || "Safekeeping", keeping, null, { appearance: "flush" }));
      if (model.recoveryCode) content.push(ui.Signal.dialogBody({ document: ui.document, inset: true, content: ui.card({
        title: copy.recoveryHead || "Store this recovery code separately.",
        supporting: copy.recoveryBody || "The downloaded backup is encrypted and cannot be restored without this one-time code. Papyrus does not save the code.",
        content: ui.field(copy.recoveryCode || "Recovery code", model.recoveryCode, null, { readOnly: true, attributes: { "data-identity-recovery-code": "" } }),
      }) }));
      content.push(ui.recordSection(copy.remove || "Remove", [identity.active ? {
        id: "identity-retire",
        title: copy.retire || "Retire identity",
        detail: (copy.inUseRetire || "{name} is in use. Use another identity first; it can then be retired here, and deleted once it is retired.").replace("{name}", name),
      } : {
        id: "identity-retire",
        title: copy.retire || "Retire identity",
        detail: copy.retireSupporting || "Stops this identity from authoring, signing, or receiving. Its data stays on this device until you delete it.",
        trailing: [ui.action("retire-identity", copy.retireAction || "Retire", "danger-secondary", busy, fingerprintAttribute)],
        setting: true,
      }], null, { appearance: "flush" }));
    }
    content.push(facts);
    return ui.shell({
      id: "identity-settings-dialog",
      eyebrow: copy.eyebrow || "Identity settings",
      title,
      caption: state,
      feedback: model.feedback || null,
      content: [ui.Signal.dialogBody({ document: ui.document, rhythm: "sections", content })],
      actions: [],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
