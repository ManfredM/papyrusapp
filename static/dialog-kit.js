// GENERATED from design-system/dialog-kit.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function initPapyrusSignalDialogKit(root) {
  "use strict";
  let fieldSequence = 0;

  function create(options) {
    const Signal = options.Signal;
    const document = options.document || root.document;
    const mode = options.mode || "fixture";
    const model = options.model || {};
    if (!Signal || !document) throw new TypeError("Dialog composition requires Signal and document");
    fieldSequence = 0;

    function button(text, variant, disabled, attributes) {
      return Signal.button({ document, text, variant: variant || "secondary", disabled: Boolean(disabled), attributes });
    }
    function action(name, text, variant, disabled, attributes) {
      const control = button(text, variant, disabled, { ...(attributes || {}), "data-dialog-action": name });
      return control;
    }
    function badge(text, variant) { return Signal.badge({ document, text, variant: variant || "outline" }); }
    function facts(rows, options = {}) {
      const facts = rows.map((row) => {
        if (!Array.isArray(row)) return row;
        const [label, value, extra] = row;
        return extra && typeof extra === "object" && !Array.isArray(extra)
          ? { label, value, attributes: extra }
          : { label, value };
      });
      const grid = Signal.factsGrid({ document, density: options.density, inset: options.inset, facts });
      rows.forEach((row, index) => {
        const id = Array.isArray(row) && typeof row[2] === "string" ? row[2] : null;
        if (id) grid.children[index].children[1].id = id;
      });
      return grid;
    }
    function card(value = {}) {
      if (value.framed === true || (value.surface != null && value.surface !== "panel")) {
        throw new TypeError("Dialog Card content must be frameless and cannot select a surface");
      }
      const { surface: _surface, ...content } = value;
      return Signal.card({ document, ...content, framed: false });
    }
    function note(title, supporting) {
      return card({ title, supporting, attributes: { role: "note" } });
    }
    // Issue #1140: one explanatory statement (boundary, warning, result) is frameless Card
    // content with an optional status Badge, never a one-row boxed List.
    function notice(value = {}) {
      const statuses = value.status == null ? [] : (Array.isArray(value.status) ? value.status : [value.status]);
      const attributes = { role: "note", ...(value.attributes || {}) };
      if (value.id) attributes.id = value.id;
      return card({
        title: value.title,
        supporting: value.detail,
        content: value.content,
        badges: statuses.map((status) => typeof status === "object" ? badge(status.text, status.variant) : badge(status)),
        actions: value.actions,
        attributes,
      });
    }
    function field(label, value, supporting, fieldOptions) {
      const attributes = { ...((fieldOptions && fieldOptions.attributes) || {}) };
      const id = attributes.id || `dialog-field-${++fieldSequence}`;
      const control = Signal.field({ document, label, value: value || "", ...(fieldOptions || {}), attributes: { id, ...attributes } });
      return Signal.fieldGroup({ document, label, labelFor: id, control, supporting });
    }
    function credentialRecord(value) {
      if (!value || !String(value.credentialName || "").trim()) throw new TypeError("credentialRecord requires credentialName");
      const identity = Signal.node("span", { document, content: [
        Signal.node("strong", { document, text: value.credentialLabel || "Credential name" }),
        " · ",
        Signal.node("code", { document, text: value.credentialName }),
      ] });
      return {
        id: value.id,
        className: "list-tile--credential",
        title: value.title,
        origin: identity,
        detail: value.detail,
        status: value.status,
        content: value.field || null,
        trailing: Signal.actionGroup({ document, actions: (value.actions || []).filter(Boolean) }),
        listAttributes: value.attributes,
      };
    }
    function recordItem(item, index) {
      if (item.selected && !item.interactive) throw new TypeError("selected Dialog record must be interactive");
      return Signal.listItem({
          document,
          id: item.id || `dialog-item-${index}`,
          attributes: item.listAttributes,
          leading: item.leading,
          leadingActions: item.leadingActions,
          trailingActions: item.trailingActions,
          trailing: item.itemTrailing,
          revealTrailing: item.revealTrailing,
          revealTrailingLayout: item.revealTrailingLayout,
          reorder: item.reorder,
          reorderLabel: item.reorderLabel,
          tile: Signal.listTile({
            document,
            className: item.className,
            titleNode: item.titleNode,
            title: item.titleNode ? null : item.title,
            origin: item.origin,
            size: item.size,
            detail: item.detail,
            detailAttributes: item.detailAttributes,
            signature: item.signature,
            status: Array.isArray(item.status) || (item.status && typeof item.status === "object")
              ? item.status
              : item.status ? { text: item.status, variant: item.variant || "outline" } : null,
            control: item.control,
            content: item.content,
            actions: item.trailing,
            composite: Boolean(item.composite || item.trailing),
            interactive: Boolean(item.interactive),
            setting: Boolean(item.setting),
            active: Boolean(item.selected),
            disabled: Boolean(item.disabled),
            onClick: item.onClick,
            attributes: item.attributes,
          }),
        });
    }
    function records(items, empty, listOptions = {}) {
      const list = Signal.list({
        document,
        items: items.map(recordItem),
        empty: empty ? Signal.listEmpty({ document, title: empty.title, supporting: empty.supporting, actions: empty.actions }) : null,
        embedded: listOptions.embedded,
        attributes: listOptions.attributes,
      });
      if (items.some((item) => item.leadingActions || item.trailingActions)) root.PapyrusListInteractions?.create?.(list);
      return list;
    }
    function recordSection(label, items, empty, sectionOptions = {}) {
      const section = Signal.listSection({
        document,
        label,
        count: sectionOptions.count,
        countLabel: sectionOptions.countLabel,
        appearance: sectionOptions.appearance,
        attributes: sectionOptions.attributes,
        actions: sectionOptions.actions,
        items: items.map(recordItem),
        empty: empty ? Signal.listEmpty({ document, title: empty.title, supporting: empty.supporting, actions: empty.actions }) : null,
      });
      if (items.some((item) => item.leadingActions || item.trailingActions)) {
        const list = Array.from(section.children).find((child) => child.classList.contains("list"));
        root.PapyrusListInteractions?.create?.(list);
      }
      return section;
    }
    function split(value) {
      return Signal.dialogSplitView({ document, ...value });
    }
    function shell(value) {
      const inventoryEntry = root.PapyrusDialogInventory?.find?.((entry) => entry.id === value.id);
      const titleId = model.titleId || `dialog-${value.id}-title`;
      // REQ-PAP-368 / DET-PAP-363 (issue #1191): a workspace presentation is a
      // region in the document area; the rail leaves it, so it has no Close.
      const workspace = mode === "application" && model.presentation === "workspace";
      const titlebar = Signal.dialogTitlebar({
        document,
        eyebrow: workspace ? null : value.eyebrow,
        close: workspace ? false : undefined,
        title: value.title,
        caption: value.caption,
        titleId,
        closeLabel: model.closeLabel || `Close ${value.title}`,
        navigationItems: value.navigationItems,
        navigationLabel: value.navigationLabel,
        feedback: value.feedback,
      });
      if (model.titlebarId) titlebar.id = model.titlebarId;
      const dialog = Signal.dialogShell({
        document,
        tagName: workspace ? "section" : mode === "application" ? "dialog" : "div",
        id: mode === "application" ? value.id : `dialog-catalogue-preview-${value.id}`,
        className: workspace ? "dialog--workspace-presentation"
          : mode === "application"
          ? (model.className || inventoryEntry?.shell)
          : [inventoryEntry?.shell, "dialog-catalogue__specimen"].filter(Boolean).join(" "),
        attributes: workspace
          ? { role: "region", "data-dialog-catalogue-id": value.id, "data-dialog-catalogue-version": inventoryEntry?.applicationVersion, "data-dialog-composition-mode": "application", "data-dialog-presentation": "workspace", ...(value.attributes || {}) }
          : mode === "application"
          ? { "data-dialog-catalogue-id": value.id, "data-dialog-catalogue-version": inventoryEntry?.applicationVersion, "data-dialog-composition-mode": "application" }
          : { role: "dialog", "data-dialog-catalogue-id": value.id },
        titleId,
        titlebar,

        content: value.content,
        actions: value.actions,
      });
      return dialog;
    }
    return Object.freeze({ Signal, document, mode, model, button, action, badge, facts, card, note, notice, field, credentialRecord, records, recordSection, split, shell });
  }

  root.PapyrusSignalDialogKit = Object.freeze({ create });
})(typeof window !== "undefined" ? window : globalThis);
