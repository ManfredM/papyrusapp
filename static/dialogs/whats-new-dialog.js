// GENERATED from design-system/dialogs/whats-new-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-391 / DET-PAP-391 (issue #1531): What's new after an update. Each
// release is frameless Card content: its version and date, its headline, then
// its paragraphs and its Added / Changed / Fixed lists as Signal summary text.
(function registerWhatsNew(root) {
  "use strict";
  // The release text is owner-written prose, never Markdown: every character
  // the summary formatter could read as syntax is escaped.
  function literal(text) { return String(text == null ? "" : text).replace(/[\\`*_~[\]()$<>#+\-!|{}.]/g, (character) => "\\" + character); }
  function releaseText(release, copy) {
    const blocks = (release.paragraphs || []).map(literal);
    [["added", copy.added || "Added"], ["changed", copy.changed || "Changed"], ["fixed", copy.fixed || "Fixed"]].forEach(([key, label]) => {
      const items = release[key] || [];
      if (items.length) blocks.push("#### " + literal(label), items.map((item) => "- " + literal(item)).join("\n"));
    });
    return blocks.join("\n\n");
  }
  root.PapyrusSignalDialogs.register("whats-new-dialog", function renderWhatsNew(options) {
    const ui = root.PapyrusSignalDialogKit.create(options); const model = options.model || {}; const copy = model.copy || {};
    const sections = (model.releases || []).map((release) => ui.card({
      eyebrow: [(copy.version || "Version {version}").replace("{version}", release.version), release.published].filter(Boolean).join(" · "),
      title: release.headline,
      content: ui.Signal.summaryText({ document: ui.document, text: releaseText(release, copy) }),
      attributes: { "data-whats-new-release": release.version },
    }));
    const body = ui.Signal.dialogBody({ document: ui.document, rhythm: "sections", content: sections });
    return ui.shell({ id: "whats-new-dialog", eyebrow: copy.eyebrow || "Papyrus", title: copy.title || "What's new", caption: model.caption || copy.caption || "Papyrus has been updated.", content: [body],
      actions: [ui.action("close", copy.close || "Close", "primary")] });
  });
})(typeof window !== "undefined" ? window : globalThis);
