// GENERATED from design-system/dialogs/ambient-workspace-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// REQ-PAP-363/364 / DET-PAP-357 (issues #1092, #1100): the ambient listening
// workspace as a modal Dialog covering the window but a margin. The transcript
// scrolls; the Hearing line and the controls stay fixed beneath it. Each turn:
// time column, then the speaker badge with its words beneath (none for a
// paragraph without speaker labels). Feedback sits beside the turn it follows.
(function registerAmbientWorkspace(root) {
  "use strict";
  root.PapyrusSignalDialogs.register("ambient-workspace-dialog", function renderAmbientWorkspace(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const S = ui.Signal, doc = ui.document;
    const model = options.model || {}, copy = model.copy || {};
    const phase = model.phase || "ready";
    const busy = Boolean(model.busy) || phase === "finishing";
    const node = (tag, value) => S.node(tag, { document: doc, ...value });

    const status = node("span", { className: "ambient-workspace__status", attributes: { id: "ambient-status" }, content: [
      S.badge({ document: doc, text: model.statusText || copy.notRecording || "Not recording", variant: model.statusVariant || "outline", attributes: { id: "ambient-phase" } }),
      // Issue #1100: feedback is being prepared; a fixed place, so nothing moves.
      model.feedbackRequesting ? S.badge({ document: doc, text: copy.preparingFeedback || "Preparing feedback…", variant: "info", attributes: { id: "ambient-preparing-feedback" } }) : null,
      // Issue #1126: a silent microphone is named beside the status, so the
      // transcript below never moves; the advice is the badge's description.
      model.silent ? S.badge({ document: doc, text: copy.silentTitle || "Papyrus hears nothing", variant: "caution",
        attributes: { id: "ambient-silent", title: copy.silentHelp || "", "aria-description": copy.silentHelp || null } }) : null,
    ].filter(Boolean) });

    // Issue #1126: how loud the microphone is, beside the status. Updated in
    // place by the workspace; the composition draws the level it is given.
    const level = Math.max(0, Math.min(1, Number(model.inputLevel) || 0));
    const lit = Math.ceil(level * 5);
    const meter = node("span", { className: "ambient-level", attributes: { id: "ambient-level", role: "meter",
      "aria-label": copy.inputLevel || "Microphone level", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(Math.round(level * 100)),
      "data-silent": model.silent ? "true" : null }, content: [
      S.materialIcon({ document: doc, symbol: "mic", size: 14 }),
      ...[1, 2, 3, 4, 5].map((step) => node("span", { className: ["ambient-level__bar", step <= lit ? "ambient-level__bar--lit" : ""].filter(Boolean) })),
    ] });
    meter.hidden = !model.microphoneLive;

    const notices = node("div", { className: "ambient-workspace__notices", attributes: { id: "ambient-notices" }, content: (model.notices || []).map((notice) => S.banner({
      document: doc, info: true, title: notice.title, detail: notice.detail, attributes: { id: notice.id },
      // Issue #1128: a notice may offer a choice of actions.
      trailing: notice.actions ? S.actionGroup({ document: doc, actions: notice.actions.map((a) => ui.action(a.action, a.label, a.variant || "secondary", busy)) })
        : notice.action ? ui.action(notice.action, notice.actionLabel, "quiet", busy) : null,
    })) });

    // Issue #1106 / DET-PAP-357: the conversation's feedback instructions,
    // closed by default. The open dialog is patched around it, so its open
    // state and an unsaved edit survive every event.
    const limit = model.instructionsLimit || 1000;
    const locale = (doc.documentElement && doc.documentElement.lang) || undefined;
    const counted = (value) => (copy.instructionsCount || "{count} of {max} characters")
      .replace("{count}", Array.from(value).length.toLocaleString(locale)).replace("{max}", limit.toLocaleString(locale));
    const saved = model.instructions || "";
    const editable = !busy && ["ready", "listening", "paused"].includes(phase);
    const instructionsField = ui.field(copy.instructionsConversation || "For this conversation", saved, copy.instructionsHelp || "Applies to this conversation from the next feedback.",
      { tagName: "textarea", rows: 4, disabled: !editable, attributes: { id: "ambient-instructions-text", maxlength: String(limit), "data-saved": saved } });
    const count = node("p", { className: "caption", text: counted(saved), attributes: { id: "ambient-instructions-count", "aria-live": "polite" } });
    const save = ui.action("save-instructions", copy.save || "Save", "secondary", true, { id: "ambient-instructions-save" });
    const textarea = instructionsField.querySelector("textarea");
    if (textarea && typeof textarea.addEventListener === "function") textarea.addEventListener("input", () => {
      count.textContent = counted(textarea.value);
      save.disabled = textarea.disabled || textarea.value === textarea.getAttribute("data-saved");
    });
    const instructions = S.disclosure({ document: doc, summary: copy.instructions || "Feedback instructions", attributes: { id: "ambient-instructions" },
      content: [instructionsField, node("div", { className: "ambient-instructions__footer", content: [count, S.actionGroup({ document: doc, actions: [save] })] })] });

    // Issue #1107: feedback is rendered like an assistant chat message, with
    // the same injection-safe renderer; a failure stays plain text.
    const formattedNote = (note) => {
      if (note.kind === "failure" || !root.PapyrusMarkdown) return note.text;
      const body = node("div", { className: "md ambient-feedback__text" });
      body.replaceChildren(root.PapyrusMarkdown.renderMarkdown(doc, note.text || ""));
      return body;
    };

    // Issue #1109: a marker where each feedback item's covered point lies in
    // the turn's text (by characters, or at its end); the note starts beside it.
    // Issue #1120: a revised turn's open corrections are marked inline;
    // markers then sit at the nearest word boundary. Issue #1146 (owner,
    // 2026-10-22): each open correction carries its own Accept and Reject
    // buttons again, right after it; the review panel of #1129 is gone.
    const feedbackMarker = (id) => node("span", { className: "ambient-turn__marker", attributes: { "data-ambient-marker": id, "aria-hidden": "true" },
      content: [S.materialIcon({ document: doc, symbol: "comment", size: 14 })] });
    const reviewKeys = (seq, index) => ({ "data-turn-seq": String(seq), "data-change-index": String(index) });
    const decisions = (seq, index) => node("span", { className: "ambient-revision__decide", content: [
      S.iconButton({ document: doc, symbol: "check", iconSize: 16, label: copy.acceptRevision || "Accept correction", variant: "quiet", tooltip: true, disabled: busy,
        attributes: { "data-dialog-action": "accept-revision", ...reviewKeys(seq, index) } }),
      S.iconButton({ document: doc, symbol: "close", iconSize: 16, label: copy.rejectRevision || "Reject correction", variant: "quiet", tooltip: true, disabled: busy,
        attributes: { "data-dialog-action": "reject-revision", ...reviewKeys(seq, index) } }),
    ] });
    // Issue #1146: editing a turn's words looks like editing a passage in the
    // document: the words framed where they stand, and the same floating
    // toolbar (Save, Cancel, a status slot) floating above them. Save waits for a change.
    const editToolbar = (row) => S.floatingPanel({ document: doc, presentation: "toolbar", role: "toolbar", className: "inline-edit-toolbar ambient-edit-toolbar",
      attributes: { id: "ambient-edit-toolbar", "aria-label": copy.editTools || "Editing tools" }, content: [
        S.actionGroup({ document: doc, layout: "toolbar", actions: [
          S.iconButton({ document: doc, symbol: "check", label: copy.save || "Save", tooltip: true,
            disabled: busy || row.draft == null || !row.draft.trim() || row.draft.trim() === row.text,
            attributes: { id: "ambient-turn-save", "data-dialog-action": "save-turn-edit", "data-turn-seq": String(row.seq) } }),
          S.iconButton({ document: doc, symbol: "close", label: copy.cancel || "Cancel", tooltip: true, disabled: busy,
            attributes: { id: "ambient-turn-cancel", "data-dialog-action": "cancel-turn-edit", "data-turn-seq": String(row.seq) } }),
        ] }),
        model.editError ? node("span", { className: "caption", text: model.editError, attributes: { role: "status", id: "ambient-edit-status" } }) : null,
      ].filter(Boolean) });
    const pieces = (row) => {
      if (!row.revision) return [{ content: row.text || "", length: Array.from(row.text || "").length }];
      const out = [];
      for (const segment of row.revision.segments) {
        if (out.length) out.push({ content: " ", length: 1 });
        if (segment.kind === "same") {
          const text = segment.words.join(" ");
          out.push({ content: text, length: Array.from(text).length });
          continue;
        }
        const corrected = segment.corrected.join(" "), heard = segment.heard.join(" ");
        const label = corrected
          ? (copy.revisionCorrected || "Corrected from “{heard}” to “{corrected}”").replace("{heard}", heard).replace("{corrected}", corrected)
          : (copy.revisionRemoved || "Removed “{heard}”").replace("{heard}", heard);
        out.push({ length: Array.from(corrected).length, content: node("span", { className: "ambient-revision", attributes: { "data-change-index": String(segment.index) }, content: [
          row.revision.showChanges && heard ? node("del", { className: "ambient-revision__heard", text: heard }) : null,
          node("mark", { className: "ambient-revision__corrected", attributes: { "aria-label": label }, content: corrected
            ? corrected : [S.materialIcon({ document: doc, symbol: "remove", size: 14 })] }),
          decisions(row.revision.seq, segment.index),
        ].filter(Boolean) }) });
      }
      return out;
    };
    const markedText = (row) => {
      const parts = pieces(row);
      const marks = (row.notes || []).map((note) => ({ id: note.id, at: Number.isInteger(note.chars) ? note.chars : Infinity }))
        .sort((a, b) => a.at - b.at);
      if (!marks.length && parts.length === 1) return row.text;
      const content = [];
      let at = 0, next = 0;
      for (const part of parts) {
        const length = part.length;
        // Plain text is split exactly at a covered point inside it.
        if (typeof part.content === "string") {
          const chars = Array.from(part.content);
          let from = 0;
          while (next < marks.length && marks[next].at < at + length) {
            const cut = Math.max(0, marks[next].at - at);
            if (cut > from) content.push(chars.slice(from, cut).join(""));
            content.push(feedbackMarker(marks[next].id));
            from = cut; next += 1;
          }
          if (from < chars.length) content.push(chars.slice(from).join(""));
        } else content.push(part.content);
        at += length;
        while (next < marks.length && marks[next].at <= at && typeof part.content !== "string") {
          content.push(feedbackMarker(marks[next].id)); next += 1;
        }
      }
      while (next < marks.length) { content.push(feedbackMarker(marks[next].id)); next += 1; }
      return content;
    };

    const turn = (row) => {
      const time = node("time", { className: "caption mono ambient-turn__time", text: row.time });
      const speaker = row.revision && row.revision.speaker;
      // Issue #1135: any settled turn's words can be edited in place.
      // The live turn keeps the button's room but hides it, so no turn moves.
      // Issue #1146 (owner): hidden while this turn's words are edited.
      const editTurn = row.editable && !row.editing ? S.iconButton({ document: doc, symbol: "edit", iconSize: 16, label: copy.editTurn || "Edit words",
        variant: "quiet", tooltip: true, className: ["ambient-turn__edit", row.live ? "ambient-turn__edit--live" : null].filter(Boolean), disabled: busy || Boolean(row.live),
        attributes: { "data-dialog-action": "edit-turn", "data-turn-seq": String(row.seq) } }) : null;
      // Issue #1146: the toolbar floats above the words, so showing it changes no layout.
      const words = row.editing
        ? node("div", { className: "ambient-turn__editing", content: [
          S.inlineEditable({ document: doc, tagName: "p", className: "ambient-turn__text", text: row.draft != null ? row.draft : row.text,
            label: copy.editTurnLabel || "Words of this turn", multiline: true, attributes: { id: "ambient-turn-edit", "data-turn-seq": String(row.seq), "data-original": row.text } }),
          editToolbar(row),
        ] })
        : node("p", { className: "ambient-turn__text", content: markedText(row) });
      const body = node("div", { className: "ambient-turn__body", content: [
        row.label || editTurn ? node("span", { className: "ambient-turn__head", content: [
          row.label ? S.badge({ document: doc, text: row.label, variant: row.uncertain ? "caution" : "outline" }) : null,
          // Issue #1120: a speaker correction names the speaker first heard.
          speaker && !row.editing ? node("span", { className: "ambient-revision ambient-revision--speaker", attributes: { "data-change-index": "speaker" }, content: [
            node("span", { className: "caption", text: (copy.revisionWas || "was {speaker}").replace("{speaker}", speaker) }),
            decisions(row.revision.seq, "speaker"),
          ] }) : null,
          editTurn,
        ].filter(Boolean) }) : null,
        words,
      ].filter(Boolean) });
      return node("div", { className: "ambient-turn", content: [time, body] });
    };
    // Issue #1120: the review bar, only while corrections are open; issue
    // #1132: also while auto-accept runs, so it can be stopped.
    const review = model.revisions || { open: 0, showChanges: false };
    const reviewBar = node("div", { className: "ambient-workspace__review", attributes: { id: "ambient-revisions" }, content: [
      node("span", { className: "caption", text: review.autoAccept && !review.open ? copy.autoAccepting || "Corrections are accepted as they arrive."
        : (copy.revisionsOpen || "Corrections to review: {count}").replace("{count}", String(review.open)) }),
      node("span", { className: "ambient-workspace__review-actions", content: [
        S.switchControl({ document: doc, label: copy.showChanges || "Show changes", checked: Boolean(review.showChanges),
          attributes: { id: "ambient-show-changes", "data-dialog-action": "toggle-revision-changes" } }),
        review.autoAccept
          ? ui.action("stop-auto-accept", copy.stopAutoAccept || "Stop Auto-Accept", "secondary", busy, { id: "ambient-accept-all" })
          : ui.action("accept-all-revisions", copy.acceptAll || "Accept all", "secondary", busy, { id: "ambient-accept-all" }),
      ] }),
    ] });
    reviewBar.hidden = !review.open && !review.autoAccept;
    // Issue #1371: a stretch that yielded no text, in its place in time,
    // with Recognise again.
    const gapRow = (row) => S.timelineRow({
      document: doc,
      id: row.id,
      start: [S.banner({ document: doc, title: copy.notTranscribed || "Not transcribed", detail: row.gap.message || row.gap.span,
        className: "ambient-gap", attributes: { "data-ambient-gap": String(row.gap.seq) },
        trailing: ui.action("recognise-gap", copy.recogniseAgain || "Recognise again", "secondary", busy || row.gap.recognising || !row.gap.possible,
          { "data-gap-seq": String(row.gap.seq), "aria-busy": row.gap.recognising ? "true" : null }) })],
      end: [],
    });
    const rows = (model.rows || []).map((row) => row.gap ? gapRow(row) : S.timelineRow({
      document: doc,
      id: row.id,
      // Issue #1131: where listening went on in a fresh stream, only the labels may restart.
      start: [row.segmentBreak ? node("p", { className: "caption", text: row.segmentContinued
        ? copy.segmentContinued || "Speaker labels may restart here."
        : copy.segment || "Listening resumed. Speaker labels may restart from here." }) : null, row.time ? turn(row) : null].filter(Boolean),
      end: (row.notes || []).map((note) => S.banner({ document: doc, info: note.kind !== "failure", reading: true, title: note.eyebrow, detail: formattedNote(note),
        className: "ambient-note", attributes: note.id ? { "data-ambient-note": note.id } : undefined })),
    }));
    const timeline = S.timeline({ document: doc, label: copy.timelineLabel || "Conversation and feedback", headings: { start: copy.conversation || "Conversation", end: copy.feedback || "Feedback" }, rows });
    const empty = S.listEmpty({ document: doc, title: copy.readyTitle || "Ready when you are", supporting: copy.readyHelp || "Press Start to listen. Audio stays on this computer." });
    empty.hidden = rows.length > 0;
    timeline.hidden = rows.length === 0;
    const transcript = S.scrollRegion({ document: doc, fill: true, content: [empty, timeline], attributes: { id: "ambient-timeline" } });

    const hearing = node("div", { className: "ambient-hearing", attributes: { id: "ambient-hearing", "aria-hidden": model.diarization === false ? "true" : null }, content: [
      node("span", { className: "caption", text: copy.hearing || "Hearing…" }),
      // A zero-width space keeps one line of body text even when nothing is heard,
      // so the line never changes height and the transcript above never moves.
      node("span", { className: "ambient-hearing__text", content: [node("bdi", { text: model.hearing || "\u200b" })] }),
    ] });
    hearing.hidden = model.diarization === false;

    // Issue #1358: speaker labels, feedback and corrections can each be
    // switched off (and on again) before Start, while listening and while
    // paused. Feedback and corrections show only when they are set up.
    const switchable = !busy && ["ready", "listening", "paused"].includes(phase);
    const labels = [
      S.switchControl({ document: doc, label: copy.diarization || "Tell speakers apart", checked: model.diarization !== false, disabled: !switchable,
        attributes: { id: "ambient-diarization", "data-dialog-action": "set-diarization" } }),
      model.feedbackSwitch ? S.switchControl({ document: doc, label: copy.feedbackSwitch || "Feedback", checked: model.feedbackSwitch.on !== false, disabled: !switchable,
        attributes: { id: "ambient-feedback-switch", "data-dialog-action": "set-feedback" } }) : null,
      model.revisionSwitch ? S.switchControl({ document: doc, label: copy.revisionSwitch || "Correct as you go", checked: model.revisionSwitch.on !== false, disabled: !switchable,
        attributes: { id: "ambient-revision-switch", "data-dialog-action": "set-revision" } }) : null,
    ].filter(Boolean);
    const actions = [];
    if (phase === "recovered") {
      actions.push(ui.action("keep", copy.keep || "Add to document", "primary", busy, { id: "ambient-keep" }));
      actions.push(ui.action("discard", copy.discard || "Discard", "secondary", busy, { id: "ambient-discard" }));
    } else {
      if (phase === "ready") actions.push(ui.action("start", copy.start || "Start", "primary", busy, { id: "ambient-start" }));
      if (phase === "listening") actions.push(ui.action("pause", copy.pause || "Pause", "secondary", busy, { id: "ambient-pause" }));
      if (phase === "paused" && !model.correcting) actions.push(ui.action("resume", copy.resume || "Resume", "primary", busy, { id: "ambient-resume" }));
      actions.push(ui.action("finish", copy.finish || "Finish", phase === "listening" || model.correcting ? "primary" : "secondary", busy || phase === "ready", { id: "ambient-finish" }));
    }
    const controls = node("div", { className: "ambient-workspace__controls", content: [...(phase === "recovered" ? [] : labels), S.actionGroup({ document: doc, actions })] });

    const dialog = ui.shell({
      id: "ambient-workspace-dialog",
      eyebrow: model.documentTitle ? (copy.forTitle || "For: {title}").replace("{title}", model.documentTitle) : null,
      title: copy.title || "Ambient listening",
      caption: node("span", { className: "ambient-workspace__caption", content: [status, meter] }),
      content: [notices, instructions, reviewBar, transcript, hearing, controls],
    });
    const close = dialog.querySelector(".dialog-close");
    if (close) close.id = "ambient-close";
    return dialog;
  });
})(typeof window !== "undefined" ? window : globalThis);
