// GENERATED from design-system/dialogs/send-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerSend(root) {
  "use strict";
  // REQ-PAP-398 / DET-PAP-398 (issue #1481): the title names the document, the
  // people are a plain list with one Switch each, search appears only for a
  // long list and matches plain text, and the button says who receives it.
  const SEARCH_THRESHOLD = 8;
  function matches(value, query) {
    const text = String(value || "").toLocaleLowerCase();
    const needle = String(query || "").trim().toLocaleLowerCase();
    return !needle || text.includes(needle);
  }
  root.PapyrusSignalDialogs.register("send-dialog", function renderSend(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const selected = new Set(model.selection || []);
    const people = model.people || [];
    const busy = Boolean(model.busy);
    const title = model.title || copy.title || "Send";
    if (people.length === 0) {
      const empty = ui.records([], { title: copy.noPeopleTitle || "Nobody to send to yet", supporting: copy.noPeopleSupporting || "Invite someone in People. Once they accept, they appear here." }, { embedded: true });
      const actions = [ui.action("manage-people", copy.openPeople || "Open People", "primary", busy)];
      if (model.allowFillIn) actions.push(ui.action("send-fill-in", copy.sendFillIn || "Send to fill in…", "secondary", busy));
      return ui.shell({ id: "send-dialog", title, caption: model.caption || "", feedback: model.feedback || null, content: [empty], actions });
    }
    const threshold = Number.isInteger(model.searchThreshold) ? model.searchThreshold : SEARCH_THRESHOLD;
    const searching = people.length > threshold;
    const visible = searching ? people.filter((person) => matches(person.name, model.filter)) : people;
    const sendToName = typeof copy.sendToName === "function" ? copy.sendToName : (name) => `${copy.sendTo || "Send to"} ${name}`;
    const items = visible.map((person) => ({
      id: person.identity,
      title: person.name,
      detail: person.available ? null : (copy.cannotReceive || "Cannot receive yet"),
      listAttributes: { "data-recipient-record": "", "data-recipient-identity": person.identity },
      control: person.available ? ui.Signal.switchControl({
        document: ui.document,
        // The row already shows the name; the Switch says it to assistive technology only.
        label: sendToName(person.name),
        labelClassName: "caption visually-hidden",
        accessibleName: sendToName(person.name),
        checked: selected.has(person.identity),
        disabled: busy,
        attributes: { "data-dialog-action": "toggle-recipient", "data-recipient-identity": person.identity },
      }) : null,
      trailing: person.available ? null : [ui.action("finish-connection", copy.finishConnection || "Finish connecting", "quiet", busy, { "data-recipient-identity": person.identity })],
      setting: true,
    }));
    const content = [];
    if (searching) {
      content.push(ui.Signal.dialogBody({ document: ui.document, inset: true, content: ui.Signal.field({ document: ui.document, label: copy.find || "Find someone", placeholder: copy.find || "Find someone", type: "search", value: model.filter || "", autocomplete: "off", attributes: { "data-dialog-action": "filter" } }) }));
    }
    content.push(ui.records(items, items.length ? null : { title: copy.noMatch || "Nobody matches", supporting: copy.noMatchSupporting || "Try another part of the name." }, { embedded: true, attributes: { "aria-label": copy.recipients || "People you can send to" } }));
    // The caller names who receives it (REQ-PAP-398); the fallback is the bare verb.
    const chosen = people.filter((person) => person.available && selected.has(person.identity));
    const confirm = model.confirmLabel || copy.send || "Send";
    const actions = [ui.action("manage-people", copy.managePeople || "Manage people", "quiet", busy)];
    if (model.allowFillIn) actions.push(ui.action("send-fill-in", copy.sendFillIn || "Send to fill in…", "secondary", busy));
    actions.push(ui.action("confirm", confirm, "primary", busy || chosen.length === 0));
    return ui.shell({
      id: "send-dialog",
      title,
      caption: model.caption || "",
      feedback: model.feedback || null,
      content,
      actions,
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
