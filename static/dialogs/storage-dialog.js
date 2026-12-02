// GENERATED from design-system/dialogs/storage-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerStorage(root) {
  "use strict";
  // Issue #1308 / DET-PAP-341: the one derivation of what the progress slot
  // shows, shared by the full render and the in-place update.
  function progressView(model) {
    const copy = model.copy || {};
    const verification = model.verification_progress;
    const verifying = verification?.outcome === "running";
    const progress = model.move_progress?.outcome === "running" ? model.move_progress : verification ? null : model.move_progress;
    const switching = Boolean(model.switching);
    const busy = Boolean(model.busy || verifying || switching || progress?.outcome === "running");
    const label = switching
      ? (copy.switchingProgress || "Switching libraries…")
      : model.progressLabel || (verifying ? (copy.verifying || "Verifying your library…") : (copy.copying || "Copying and verifying your library…"));
    const value = switching ? null : progress?.percentage;
    const determinate = value != null && Number.isFinite(Number(value));
    return { verification, verifying, progress, busy, show: Boolean(busy || progress), label, value: determinate ? value : null, max: determinate ? 100 : null, determinate };
  }

  // Issue #1308: everything a poll can change without changing the page's
  // structure (the progress label, count and percentage) is left out, so equal
  // keys mean the mounted page can be updated in place.
  function structureKey(model) {
    const view = progressView(model || {});
    const { move_progress: move, verification_progress: verification, progressLabel: _label, copy: _copy, ...rest } = model || {};
    return JSON.stringify({
      rest,
      progress: view.show ? (view.determinate ? "determinate" : "indeterminate") : "none",
      move: move ? move.outcome ?? null : null,
      verification: verification ? [verification.outcome ?? null, verification.error ?? null] : null,
    });
  }

  // Updates the mounted progress element of a rendered storage page in place.
  // Returns false when the page has no compatible progress element; the owner
  // then renders the page again.
  function update(container, model, Signal) {
    const view = progressView(model || {});
    const mounted = container?.querySelector?.("[data-storage-progress]") || null;
    if (!view.show) return mounted == null;
    if (!mounted || !Signal?.progress?.update) return false;
    return Signal.progress.update(mounted, { label: view.label, value: view.value, max: view.max, attributes: { "aria-label": view.label } });
  }

  function fill(template, values) {
    return String(template).replace(/\{(\w+)\}/g, (match, name) => (values[name] == null ? match : String(values[name])));
  }
  function fallbackDate(ms) {
    const date = new Date(Number(ms));
    return Number.isFinite(date.getTime()) ? date.toISOString().slice(0, 10) : "—";
  }
  function fallbackSize(bytes) {
    const value = Number(bytes);
    if (!Number.isFinite(value) || value < 0) return "—";
    if (value >= 1e9) return `${(value / 1e9).toFixed(1)} GB`;
    if (value >= 1e6) return `${(value / 1e6).toFixed(1)} MB`;
    return `${Math.max(1, Math.round(value / 1e3))} KB`;
  }

  root.PapyrusStorageDialog = Object.freeze({ progressView, structureKey, update });

  root.PapyrusSignalDialogs.register("storage-dialog", function renderStorage(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const state = model.state || "local";
    const protectedState = state === "protected" || state === "repaired";
    const unavailable = state === "failed" || state === "unavailable";
    // REQ-PAP-294 / DET-PAP-291: the newest library has not arrived yet, so
    // this Mac stays read-only and does not take over.
    const arriving = state === "arriving";
    const readOnly = Boolean(model.read_only) || arriving;
    const view = progressView(model);
    const { verification, progress, busy } = view;
    const custom = model.backend === "Chosen folder";
    const managedIcloud = model.backend === "Papyrus iCloud";
    // REQ-PAP-413 / DET-PAP-417: where protected storage is deferred, say so
    // and offer only what works there.
    const platformUnavailable = model.protection_available === false;
    const stateTitle = unavailable
      ? (copy.unavailable || "Library unavailable")
      : arriving ? (copy.arriving || "Waiting for the newest library")
      : readOnly ? (copy.readOnly || "Protected — another Mac is writing")
        : protectedState
          ? custom ? (copy.custom || "Stored in your chosen folder") : (copy.protected || "Stored in iCloud Drive")
          : (copy.local || "Stored on this Mac");
    // REQ-PAP-294: Take over names the other computer and its last change.
    const writerDetail = model.writer_device
      ? model.writerLastChangeLabel
        ? fill(copy.takeOverDetail || "{computer} is working on this library (last change {date}). Taking over makes this Mac's library the official one.", { computer: model.writer_device, date: model.writerLastChangeLabel })
        : fill(copy.takeOverDetailNoDate || "{computer} is working on this library. Taking over makes this Mac's library the official one.", { computer: model.writer_device })
      : null;
    const detail = unavailable
      ? (model.error || copy.unavailableDetail || "Papyrus will not open an empty replacement library.")
      : arriving
        ? (model.error || copy.arrivingDetail || "iCloud is still bringing the newest version of this library to this Mac. Papyrus keeps it read-only until it has arrived.")
      : readOnly
        ? (writerDetail || copy.readOnlyDetail || "Review the named writer before taking over. Papyrus will prevent that Mac from saving stale work.")
      : protectedState
        ? custom
          ? (copy.customDetail || "Every completed change is written to the folder you selected.")
          : (copy.protectedDetail || "Every completed change is stored as a verified generation that another Mac can recover.")
        : (copy.localDetail || "This library is stored only on this Mac and is not automatically backed up. Use iCloud for the safest built-in protection, or choose another folder you control.");

    // REQ-PAP-295 / DET-PAP-364: a failed switch request keeps the previous
    // library and reports its reason here until it is dismissed.
    const request = model.last_request;
    const requestFailed = request && request.outcome !== "succeeded";
    const requestNotice = request ? ui.notice({
      id: "storage-last-request",
      title: requestFailed ? (copy.requestFailed || "The library was not switched") : (copy.requestSucceeded || "Papyrus switched libraries"),
      detail: requestFailed ? (request.error || copy.requestFailedDetail || "Papyrus kept your previous library.") : null,
      status: requestFailed ? { text: copy.requestFailedBadge || "Not switched", variant: "error" } : { text: copy.requestSucceededBadge || "Done", variant: "success" },
      actions: [ui.action("request-dismiss", copy.dismiss || "Dismiss", "secondary", busy)],
    }) : null;

    const switchingNotice = model.switching ? ui.notice({
      id: "storage-switching",
      title: copy.switchingTitle || "Papyrus is switching libraries",
      detail: copy.switchingDetail || "Papyrus closes and opens again with the library you chose. This takes a moment.",
    }) : null;

    // REQ-PAP-290 / REQ-PAP-291 / DET-PAP-291: one comparison of both
    // libraries. Keeping this Mac's library is the default; nothing changes
    // until the user chooses.
    const pending = model.occupied_destination || null;
    const discovered = model.discovered_library || null;
    // A library still arriving, or one Papyrus could not check ("failed"), is
    // never offered as a choice.
    const offered = discovered && (discovered.state === "available" || discovered.state === "occupied");
    const choiceLibrary = pending ? pending.destination : offered ? discovered : null;
    let choice = null;
    if (choiceLibrary && !model.switching) {
      const occupied = Boolean(pending) || choiceLibrary.state === "occupied";
      const folder = pending ? pending.source === "folder" : false;
      const thisMac = (pending && pending.this_mac) || model.this_mac || {};
      const count = (value) => (value == null ? "—" : String(value));
      const libraryFacts = [
        [copy.choiceComputer || "Computer", choiceLibrary.computer || "—", "storage-choice-computer"],
        [copy.choiceLastChange || "Last change", choiceLibrary.lastChangeLabel || (choiceLibrary.last_change_unix_ms ? fallbackDate(choiceLibrary.last_change_unix_ms) : "—"), "storage-choice-last-change"],
        [copy.choiceIdentities || "Identities", count(choiceLibrary.identities), "storage-choice-identities"],
        [copy.choiceDocuments || "Documents", count(choiceLibrary.documents), "storage-choice-documents"],
      ];
      const notes = [
        choiceLibrary.older ? { text: copy.choiceOlder || "Older than this Mac's library", variant: "caution" } : null,
        choiceLibrary.unrelated ? { text: copy.choiceUnrelated || "A different library", variant: "caution" } : null,
        choiceLibrary.lease === "live" ? { text: copy.choiceInUse || "In use on another Mac", variant: "live" } : null,
      ].filter(Boolean);
      const other = ui.card({
        title: folder ? (copy.choiceFolderLibrary || "Library in this folder") : (copy.choiceIcloudLibrary || "Library in iCloud"),
        badges: notes.map((note) => ui.badge(note.text, note.variant)),
        content: ui.facts(libraryFacts, { density: "compact" }),
        attributes: { "data-storage-library": "other" },
      });
      const mine = ui.card({
        title: copy.choiceThisMac || "This Mac's library",
        content: ui.facts([
          [copy.choiceIdentities || "Identities", count(thisMac.identities), "storage-choice-mac-identities"],
          [copy.choiceDocuments || "Documents", count(thisMac.documents), "storage-choice-mac-documents"],
        ], { density: "compact" }),
        attributes: { "data-storage-library": "this-mac" },
      });
      const replaceOffered = occupied && choiceLibrary.lease !== "live";
      const keep = ui.action("choice-keep", copy.choiceKeep || "Keep this Mac's library", "primary", busy, { autofocus: "", "data-storage-default-focus": "" });
      choice = ui.card({
        title: occupied ? (copy.choiceOccupiedTitle || "This place already holds a Papyrus library") : (copy.choiceTitle || "A Papyrus library is in iCloud"),
        supporting: copy.choiceDetail || "Choose which library to use on this Mac. Nothing changes until you choose. If you use the other library, this Mac's library is kept as a copy first.",
        content: [other, mine],
        actions: [
          ui.action("choice-use", folder ? (copy.choiceUseFolder || "Use the library in this folder") : (copy.choiceUseIcloud || "Use the library from iCloud"), "secondary", busy),
          replaceOffered ? ui.action("choice-replace", copy.choiceReplace || "Replace it with this Mac's library", "secondary", busy) : null,
          keep,
          pending ? ui.action("choice-cancel", copy.choiceCancel || "Cancel", "secondary", busy) : null,
        ].filter(Boolean),
        attributes: { id: "storage-choice", "data-storage-choice": occupied ? "occupied" : "discovered" },
      });
    }
    const arrivingNotice = !choice && discovered && discovered.state === "arriving" ? ui.notice({
      id: "storage-discovered-arriving",
      title: copy.discoveredArriving || "A library is arriving from iCloud",
      detail: copy.discoveredArrivingDetail || "iCloud is still bringing a Papyrus library to this Mac. Papyrus offers it here once it has arrived.",
    }) : null;
    // REQ-PAP-290 / DET-PAP-364: discovery that failed leaves this Mac's
    // library as it is and says why, as a plain note.
    const failedNotice = !choice && discovered && discovered.state === "failed" ? ui.notice({
      id: "storage-discovered-failed",
      title: copy.discoveredFailed || "Papyrus could not open the library in iCloud",
      detail: discovered.reason || copy.discoveredFailedDetail || "The library on this Mac is unchanged.",
    }) : null;

    // REQ-PAP-293 / REQ-PAP-295 / DET-PAP-365: every kept library copy with
    // its date, reason and size, and Restore.
    const reasons = {
      "before-joining-icloud": copy.reasonJoining || "Before joining your iCloud library",
      "before-using-another-library": copy.reasonAnother || "Before using another library",
      "before-restoring-a-copy": copy.reasonRestoring || "Before restoring a copy",
      "lost-lease": copy.reasonLostLease || "A change not saved after another Mac took over",
      "before-replacing-a-library": copy.reasonReplacing || "Before replacing a library",
    };
    const copies = Array.isArray(model.library_copies) ? model.library_copies : [];
    const copiesSection = copies.length ? ui.recordSection(copy.copiesTitle || "Library copies", copies.map((item) => ({
      id: `storage-copy-${item.id}`,
      setting: true,
      title: item.dateLabel || fallbackDate(item.created_unix_ms),
      detail: [reasons[item.reason] || copy.reasonOther || "Kept library copy", item.sizeLabel || fallbackSize(item.size_bytes)].join(" · "),
      trailing: ui.Signal.actionGroup({ document: ui.document, actions: [ui.action("restore-copy", copy.restore || "Restore", "secondary", busy, { "data-copy-id": String(item.id) })] }),
      listAttributes: { "data-storage-copy": String(item.id) },
    })), null, { attributes: { id: "storage-copies" } }) : null;

    const progressNode = view.show ? ui.Signal.progress({
      document: ui.document, label: view.label,
      value: view.value, max: view.max,
      attributes: { "aria-label": view.label, "data-storage-progress": "" },
    }) : null;

    return ui.shell({
      id: "storage-dialog",
      eyebrow: copy.eyebrow || "Library",
      title: copy.title || "Storage and recovery",
      feedback: model.feedback || (verification?.outcome === "failed" ? { text: verification.error || copy.actionFailed || "Verification failed. Retry to continue.", kind: "error" } : verification?.outcome === "succeeded" ? { text: copy.verificationComplete || "Library verification complete.", kind: "success" } : null) || (!unavailable && !arriving && model.error ? { text: model.error, kind: "error" } : null),
      content: [
        requestNotice,
        switchingNotice,
        ui.notice({ id: "storage-status", title: stateTitle, detail,
          status: {
          text: unavailable ? (copy.needsAttention || "Needs attention") : arriving ? (copy.arrivingBadge || "Arriving") : protectedState ? (copy.verified || "Verified") : (copy.localBadge || "Local"),
          variant: unavailable ? "error" : arriving ? "caution" : protectedState ? "success" : "caution",
        } }),
        progressNode,
        choice,
        arrivingNotice,
        failedNotice,
        ui.facts([
          [copy.location || "Location", model.display_location || "—", "storage-location"],
          [copy.generation || "Verified generation", model.generation || "—", "storage-generation"],
          [copy.writer || "Writer", model.writer_device || "—", "storage-writer"],
          [copy.repaired || "Recovered items", String(model.repaired_entries || 0), "storage-repaired"],
        ], { density: "compact" }),
        model.quarantined_entries
          ? ui.note(copy.recoveryTitle || "Recovery copy kept", copy.recoveryDetail || `${model.quarantined_entries} changed item(s) were preserved outside the working library.`)
          : null,
        copiesSection,
        platformUnavailable ? ui.notice({
          id: "storage-unavailable-on-platform",
          title: copy.unavailableOnPlatform || "Protected storage isn't available on Windows yet",
          detail: copy.unavailableOnPlatformDetail || "Your library stays on this computer. Protected storage comes to Papyrus for Windows in a later version.",
        }) : null,
        // REQ-PAP-295: the one-library-per-Apple-ID statement whenever iCloud is available.
        model.one_library_per_apple_id ? ui.notice({ id: "storage-one-library", title: copy.oneLibrary || "iCloud holds one Papyrus library per Apple ID." }) : null,
      ].filter(Boolean),
      actions: platformUnavailable ? [
        ui.action("reveal", copy.reveal || "Show in Finder", "secondary", busy),
      ] : unavailable ? [
        ui.action("retry", copy.retry || "Retry", "primary", busy),
      ] : [
        ui.action("reveal", copy.reveal || "Show in Finder", "secondary", busy),
        ui.action("change", copy.change || "Choose folder…", "secondary", busy),
        !readOnly && !managedIcloud ? ui.action("icloud", copy.useIcloud || "Use iCloud", protectedState ? "secondary" : "primary", busy) : null,
        protectedState && !readOnly ? ui.action("return-local", copy.returnLocal || "Move back to this Mac", "secondary", busy) : null,
        readOnly && !arriving ? ui.action("takeover", copy.takeOver || "Take over on this Mac", "primary", busy) : null,
        protectedState ? ui.action("verify", copy.verify || "Verify now", readOnly ? "secondary" : "primary", busy) : null,
      ].filter(Boolean),
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
