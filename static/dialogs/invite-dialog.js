// GENERATED from design-system/dialogs/invite-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerInvite(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("invite-dialog", function renderInvite(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const ready = Boolean(model.ready) || options.state === "Invitation ready";
    const days = Number(model.days || 7);
    const dayActions = [1, 7, 30].map((value) => ui.action("set-lifetime", `${value} ${value === 1 ? "day" : "days"}`, days === value ? "primary" : "secondary", Boolean(model.busy), { "data-days": value, "aria-pressed": String(days === value) }));
    if (ready) {
      return ui.shell({
        id: "invite-dialog",
        eyebrow: copy.eyebrow || "Connect",
        title: copy.sendInvitation || "Send the invitation",
        caption: copy.sendInvitationCaption || "Use the same way you already write to them. Papyrus does not send it.",
        feedback: model.feedback || null,
        content: [
          ui.notice({ id: "invitation-ready", title: copy.ready || "Invitation ready", detail: copy.readySupporting || "They accept once. Then you can send documents to each other.", status: { text: copy.oneUseDays || `One use · ${days} days`, variant: "success" } }),
          ui.field(copy.message || "Invitation message", model.message || copy.messagePreparing || "Invitation ready…", copy.messageSupporting || "Read it over before you send it.", { tagName: "textarea", rows: 8, readOnly: true, attributes: { "data-invite-message": "" } }),
          ui.recordSection(copy.delivery || "Send invitation", [
            { id: "email", title: copy.emailDelivery || "Email", detail: copy.emailDeliverySupporting || "Open a draft addressed to this person.", trailing: ui.action("write-email", copy.writeEmail || "Write email", "primary", Boolean(model.busy)) },
            { id: "copy-message", title: copy.messageDelivery || "Complete message", detail: copy.messageDeliverySupporting || "Copy the explanation and invitation together.", trailing: ui.action("copy-message", copy.copyMessage || "Copy message", "secondary", Boolean(model.busy)) },
            { id: "copy-invitation", title: copy.invitationOnly || "Invitation only", detail: copy.invitationOnlySupporting || "Copy only the one-time invitation.", trailing: ui.action("copy-invitation", copy.copyInvitationOnly || "Copy invitation only", "secondary", Boolean(model.busy)) },
            { id: "save-invitation", title: copy.invitationFile || "Invitation file", detail: copy.invitationFileSupporting || "Save a file you can hand over another way.", trailing: ui.action("save-invitation", copy.saveInvitationFile || "Save invitation file", "secondary", Boolean(model.busy)) },
          ], null, { appearance: "flush" }),
        ],
        actions: [],
      });
    }
    return ui.shell({
      id: "invite-dialog",
      eyebrow: copy.eyebrow || "Connect",
      title: model.personName ? `${copy.invite || "Invite"} ${model.personName}` : (copy.title || "Invite someone"),
      caption: copy.caption || "They accept once. Then you can send documents to each other.",
      feedback: model.feedback || null,
      content: [
        ui.field(copy.name || "Name", model.personName || "", copy.nameSupporting || "A name on this device, so you can recognise the invitation later.", { attributes: { "data-invite-name": "", "data-dialog-action": "name" } }),
        ui.field(copy.email || "Email address (optional)", model.email || "", copy.emailSupporting || "Used only to address a draft in your mail app. Papyrus does not send or keep it.", { type: "email", autocomplete: "off", attributes: { maxlength: "200", "data-invite-email": "", "data-dialog-action": "email" } }),
        ui.recordSection(copy.lifetime || "Invitation lifetime", [{ id: "lifetime", title: (copy.lifetimeDisclosure || "Invitation lasts {days} days").replace("{days}", String(days)), detail: copy.lifetimeSupporting || "Seven days is enough for someone to install Papyrus and accept. You can take the invitation back before then.", content: ui.Signal.actionGroup({ document: ui.document, actions: dayActions }) }], null, { appearance: "flush" }),
      ],
      actions: [ui.action("create", copy.create || "Create invitation", "primary", Boolean(model.busy))],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
