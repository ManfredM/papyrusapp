// GENERATED from design-system/dialogs/peers-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerPeers(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("peers-dialog", function renderPeers(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const inbox = model.inbox || [];
    const reviews = model.reviews || [];
    const shared = model.shared || [];
    // REQ-PAP-397 / DET-PAP-397 (issue #1481): Open and Reject are labelled
    // Buttons below the record's text, always visible, and a pending record
    // carries no status Badge: everything waiting here is verified and pending.
    const recordActions = (item, type) => {
      const openLabel = item.openLabel || (type === "review" ? (copy.openReview || "Open review") : (copy.open || "Open"));
      const rejectLabel = item.rejectLabel || (copy.reject || "Reject");
      const busy = Boolean(model.busy || item.busy);
      return [
        ui.action(`open-${type}`, openLabel, "secondary", busy, { [`data-${type}-id`]: item.id }),
        ui.action(`reject-${type}`, rejectLabel, "quiet", busy, { [`data-${type}-id`]: item.id }),
      ];
    };
    const pendingRow = (item, type) => ({
      ...item,
      status: null,
      trailing: recordActions(item, type),
      listAttributes: { ...(item.listAttributes || {}), "data-dialog-record": "", [`data-${type}-id`]: item.id },
    });
    const pendingRows = (items, type) => items.flatMap((item) => {
      const current = pendingRow(item, type);
      if (type !== "inbox" || !Array.isArray(item.versions) || item.versions.length < 2) return [current];
      return [current, ...item.versions.slice(1).map((version) => pendingRow({
        ...version,
        title: version.title || `${copy.olderVersions || "Earlier"} · ${copy.version || "Version"} ${version.version}`,
        origin: version.origin || item.origin,
      }, "inbox"))];
    });
    const sentRows = shared.map((item) => ({
      ...item,
      status: item.status ? { text: item.status, variant: item.variant || "outline" } : null,
      listAttributes: { ...(item.listAttributes || {}), "data-dialog-record": "", "data-sent-id": item.id },
    }));
    const selected = model.selected || (options.state === "Reviews" ? "reviews" : options.state === "Sent" ? "shared" : "inbox");
    const sections = [
      { key: "inbox", label: copy.inbox || "Inbox", count: inbox.length, title: copy.inboxTitle || "Received documents", supporting: copy.inboxSupporting || "Open imports the verified original into your library. Reject permanently removes this pending copy.", rows: pendingRows(inbox, "inbox"), empty: { title: copy.inboxEmptyTitle || "Inbox is empty", supporting: copy.inboxEmptySupporting || "Documents shared directly with you appear here." } },
      { key: "reviews", label: copy.reviews || "Reviews", count: reviews.length, title: copy.reviewsTitle || "Received reviews", supporting: copy.reviewsSupporting || "Open keeps the signed review evidence and shows its comments. Reject removes this pending review.", rows: pendingRows(reviews, "review"), empty: { title: copy.reviewsEmptyTitle || "No reviews", supporting: copy.reviewsEmptySupporting || "Reviews shared directly with you appear here." } },
      { key: "shared", label: copy.sent || "Sent", count: shared.length, title: copy.sentTitle || "Sent documents", supporting: copy.sentSupporting || "Only completed or unsettled direct deliveries for this identity appear here.", rows: sentRows, empty: { title: copy.sentEmptyTitle || "Nothing sent yet", supporting: copy.sentEmptySupporting || "Completed direct deliveries for this document appear here." } },
    ];
    const selectedSection = sections.find((section) => section.key === selected) || sections[0];
    const navigation = ui.records(sections.map((section) => ({
      id: `sharing-${section.key}-navigation`,
      title: section.label,
      status: section.count > 0 ? { text: String(section.count), variant: "outline" } : null,
      selected: section.key === selectedSection.key,
      interactive: true,
      attributes: {
        "data-dialog-action": "select-section",
        "data-section": section.key,
        ...(section.key === selectedSection.key ? { "aria-current": "true" } : {}),
      },
    })), null, { embedded: true });
    const selectedRecords = ui.Signal.node("section", {
      document: ui.document,
      attributes: { "data-sharing-section": selectedSection.key },
      content: ui.records(selectedSection.rows, selectedSection.empty, {
        embedded: true,
        attributes: { "aria-label": selectedSection.title },
      }),
    });
    const detailContent = ui.Signal.dialogBody({
      document: ui.document,
      content: [selectedRecords],
    });
    // REQ-PAP-399 / DET-PAP-399 (issue #1565): as a workspace the records fill
    // the width and neither column repeats a heading: the chosen row already
    // names the section and carries its count. Both keep accessible names.
    const workspace = options.mode === "application" && model.presentation === "workspace";
    const sectionsName = copy.sections || "Sharing";
    const split = workspace ? ui.split({
      attributes: { "data-fill": "" },
      navigationAttributes: { "aria-label": sectionsName },
      navigationContent: navigation,
      detailAttributes: { "aria-label": selectedSection.label },
      detailContent,
    }) : ui.split({
      navigationLabel: sectionsName,
      navigationContent: navigation,
      detailLabel: selectedSection.label,
      detailTrailing: selectedSection.count > 0 ? ui.badge(String(selectedSection.count)) : null,
      detailContent,
    });
    const shellActions = Array.isArray(model.actions)
      ? model.actions.map((entry) => ui.action(entry.action, entry.label, entry.variant || "secondary", Boolean(entry.disabled), entry.attributes))
      : [];
    return ui.shell({ id: "peers-dialog", title: copy.title || "Sharing", caption: model.caption || (model.identityName ? `Working as ${model.identityName}` : ""), feedback: model.feedback || null, content: [split], actions: shellActions });
  });
})(typeof window !== "undefined" ? window : globalThis);
