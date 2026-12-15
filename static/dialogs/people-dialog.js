// GENERATED from design-system/dialogs/people-dialog.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
(function registerPeople(root) {
  "use strict";

  root.PapyrusSignalDialogs.register("people-dialog", function renderPeople(options) {
    const ui = root.PapyrusSignalDialogKit.create(options);
    const model = options.model || {};
    const copy = model.copy || {};
    const identities = model.identities || [];
    const selected = model.selectedFingerprint || identities.find((item) => item.active)?.fingerprint || identities[0]?.fingerprint;

    function action(name, label, identity, variant, extra) {
      return ui.action(name, label, variant, Boolean(model.busy), { "data-person-identity": identity, ...(extra || {}) });
    }

    if (model.howConnecting || options.state === "How connecting works") {
      const steps = [
        { number: "1", variant: "info", title: copy.howStep1Title || "You invite", detail: copy.howStep1Body || "Papyrus writes a one-time invitation. You send it the same way you already write to them. Papyrus does not send it for you." },
        { number: "2", variant: "info", title: copy.howStep2Title || "They accept", detail: copy.howStep2Body || "They open People, press Accept invite, and paste it. That is their agreement. One Accept connects you both." },
        { number: "3", variant: "success", title: copy.howStep3Title || "You are connected", detail: copy.howStep3Body || "You can send documents to each other. Incoming documents wait in Inbox until you Open or Reject them." },
      ];
      return ui.shell({
        id: "people-dialog",
        eyebrow: copy.eyebrow || "Connect",
        title: copy.howConnecting || "How connecting works",
        caption: copy.howConnectingCaption || "Both people agree. That is one extra step compared with an address book — and it is why someone who has one of your documents still cannot send you anything.",
        feedback: model.feedback || null,
        content: [ui.Signal.dialogBody({ document: ui.document, inset: true, content: [
          ui.records(steps.map((step) => ({
            id: `how-connecting-step-${step.number}`,
            leading: ui.badge(step.number, step.variant),
            title: step.title,
            detail: step.detail,
            listAttributes: { "aria-label": `${step.number}. ${step.title}. ${step.detail}` },
          })), null, { attributes: { "aria-label": copy.howConnecting || "How connecting works" } }),
          ui.note(copy.howStayInControl || "You stay in control", copy.howStayInControlBody || "Later you can stop sending, stop receiving, or block — without asking them again. Receive-off only pauses; you can turn it back on."),
        ] })],
        actions: [
          ui.action("create-invitation", copy.createInvitation || "Invite someone", "primary", Boolean(model.busy)),
          ui.action("use-invitation", copy.useInvitation || "Accept invite"),
          ui.action("continue-people", copy.continueToPeople || "Continue to People", "quiet"),
        ],
      });
    }

    if (model.loading) {
      const loadingLabel = copy.loadingIdentities || "Loading identities…";
      return ui.shell({
        id: "people-dialog",
        eyebrow: copy.eyebrow || "People",
        title: copy.title || "People",
        feedback: model.feedback || null,
        attributes: { "data-people-loading": "true", "aria-busy": "true" },
        content: [ui.Signal.dialogBody({
          document: ui.document,
          inset: true,
          content: [ui.Signal.progress({
            document: ui.document,
            label: loadingLabel,
            attributes: { "data-people-loading-progress": "true" },
          })],
        })],
        actions: [],
      });
    }

    function exchangeRecords(person) {
      const shared = person.sharedDocuments || [];
      const pageSize = 20;
      const limit = Math.max(pageSize, Number(model.personHistoryLimit) || pageSize);
      const visible = shared.slice(0, limit);
      return ui.recordSection(copy.sharedDocuments || "Shared documents", visible.map((entry, index) => ({
          id: `${person.identity}-shared-${index}`,
          title: entry.title || copy.untitled || "Untitled document",
          detail: [entry.version, entry.displayAt || entry.at].filter(Boolean).join(" · "),
          status: { text: entry.direction === "in" ? (copy.received || "Received") : (copy.sharedWith || "Shared with"), variant: entry.direction === "in" ? "info" : "success" },
        })), { title: copy.noSharedDocuments || "No shared documents", supporting: copy.noSharedDocumentsSupporting || "Nothing has travelled between you yet." }, {
          count: shared.length,
          appearance: "flush",
          attributes: { "data-peer-shared-documents": "" },
          actions: visible.length < shared.length ? ui.Signal.actionGroup({
            document: ui.document,
            actions: [ui.action("show-more-person-history", copy.moreSharedDocuments || "Show more documents", "quiet")],
          }) : null,
        });
    }

    function relationshipStatus(person) {
      const relationship = person.relationship === "connected"
        ? [copy.connected || "Connected", "success"]
        : person.relationship === "partly-connected"
          ? [copy.partlyConnected || "Partly connected", "caution"]
          : person.relationship === "waiting"
            ? [copy.waiting || "Waiting", "live"]
            : [copy.remembered || "Remembered", "outline"];
      return { text: relationship[0], variant: relationship[1] };
    }

    function listStatus(person) {
      if (person.relationship === "connected") return null;
      if (person.relationship === "waiting") return { text: copy.waiting || "Waiting", variant: "live" };
      if (person.relationship === "partly-connected") return relationshipStatus(person);
      return { text: copy.notConnected || "Not connected", variant: "outline" };
    }

    function personRecord(person) {
      const title = ui.Signal.editableLabel({
        document: ui.document, text: person.name, typography: "body", tagName: "h3",
        attributes: { tabindex: "0", "aria-description": copy.editableHint || "Editable name. Long press, double-click, or press F2 to edit.", "data-info-tooltip": copy.editableHint || "Editable name.", "data-dialog-action": "rename-person", "data-person-identity": person.identity },
      });
      return {
        id: person.identity,
        titleNode: title,
        detail: person.relationship === "waiting"
          ? (person.waitingDetail || copy.waitingForThemSupporting || "Invitation sent.")
          : person.relationship === "partly-connected"
            ? (copy.partlyConnectedDetail || "Connection setup is not finished in both directions.")
            : person.relationship === "remembered" || !person.relationship
              ? (copy.rememberedDetail || "Saved from a document. Not connected yet.")
              : null,
        listAttributes: { "data-person-record": "", "data-person-identity": person.identity },
        // REQ-PAP-395: a connected person carries no badge in the list.
        status: listStatus(person),
        interactive: true,
        composite: true,
        selected: person.identity === selectedPersonId,
        attributes: {
          role: "button",
          tabindex: "0",
          "aria-label": `${person.name}, ${relationshipStatus(person).text}`,
          "data-dialog-action": "select-person",
          "data-person-identity": person.identity,
        },
      };
    }

    function personDetail(person) {
      const rows = [];
      const shared = person.sharedDocuments || [];
      if (person.relationship === "waiting") {
        rows.push({
          id: `${person.identity}-waiting`,
          title: copy.waitingForThem || "Waiting for them to accept",
          detail: person.waitingDetail || copy.waitingForThemSupporting || "You can take the invitation back until they use it.",
          trailing: [action("withdraw-invitation", copy.takeBackInvitation || "Take back invitation", person.identity, "danger-secondary", { "data-invitation-id": person.invitationId || "" })],
          setting: true,
        });
      }
      if (person.relationship === "connected" || person.relationship === "partly-connected") {
        if (person.personToUser) rows.push({
            id: `${person.identity}-receive`,
            title: (copy.receiveFrom || "Receive documents from {name}").replace("{name}", person.name),
            detail: (copy.incomingSupporting || "{name} may deliver to Inbox. Every arrival waits until you Open or Reject it.").replace("{name}", person.name),
            control: ui.Signal.switchControl({
              document: ui.document,
              label: copy.receive || "Receive",
              accessibleName: (copy.receiveAccessible || "Let {name} send me documents").replace("{name}", person.name),
              checked: person.receive !== false,
              disabled: Boolean(model.busy),
              attributes: { "data-dialog-action": "toggle-person-receive", "data-person-identity": person.identity },
            }),
            setting: true,
          });
        if (person.userToPerson) rows.push({
            id: `${person.identity}-send`,
            title: (copy.sendTo || "Send documents to {name}").replace("{name}", person.name),
            detail: (copy.outgoingSupporting || "Off only stops you sending to {name}. You can turn it back on.").replace("{name}", person.name),
            control: ui.Signal.switchControl({
              document: ui.document,
              label: copy.send || "Send",
              accessibleName: (copy.sendAccessible || "Send documents to {name}").replace("{name}", person.name),
              checked: person.send !== false,
              disabled: Boolean(model.busy),
              attributes: { "data-dialog-action": "toggle-person-send", "data-person-identity": person.identity },
            }),
            setting: true,
          });
        if (!person.userToPerson || !person.personToUser) {
          const finishActions = [];
          if (!person.userToPerson) {
            finishActions.push(action("use-invitation", copy.useTheirInvitation || "Use their invitation", person.identity, "secondary"));
            finishActions.push(action("request-permission", copy.requestPermission || "Request permission to send", person.identity, "secondary"));
          }
          if (!person.personToUser) {
            finishActions.push(action("create-invitation", copy.createInvitation || "Invite someone", person.identity, "secondary"));
          }
          rows.push({
            id: `${person.identity}-finish`,
            title: copy.finishSetup || "Finish setup",
            detail: [
              !person.userToPerson ? (copy.finishSetupSend || "To send documents, use their invitation or request permission.") : "",
              !person.personToUser ? (copy.finishSetupReceive || "To receive documents, create an invitation for them.") : "",
            ].filter(Boolean).join(" "),
            trailing: finishActions,
            setting: true,
          });
        }
        if (model.keyLendingEnabled && !person.blocked) {
          const activeLoans = Array.isArray(person.lentKeyLeases) ? person.lentKeyLeases.filter((loan) => loan && loan.status === "active") : [];
          const totals = person.lentKeyTotals || null;
          const totalTurns = Number(totals?.total_turns || activeLoans.reduce((sum, l) => sum + Number(l.turns_used || 0), 0));
          const totalTokens = Number(totals?.total_tokens || activeLoans.reduce((sum, l) => sum + Number(l.total_tokens || 0), 0));
          const loanSummaryParts = [];
          if (activeLoans.length) {
            loanSummaryParts.push(activeLoans.map((loan) => `${loan.provider} (${Math.max(0, Number(loan.max_turns || 0) - Number(loan.turns_used || 0))}/${loan.max_turns})`).join(" · "));
          }
          if (totals || activeLoans.length) {
            loanSummaryParts.push(`${totalTurns} ${copy.totalTurnsUnit || "turns"} · ${totalTokens} ${copy.totalTokensUnit || "tokens"}`);
          }
          const loanSummary = loanSummaryParts.length
            ? loanSummaryParts.join(" · ")
            : (copy.noLentKeysSupporting || "Lend one of your AI provider keys with a turn allowance and instant revocation.");
          const loanActions = activeLoans.map((loan) =>
            action("revoke-person-key-lease", copy.revokeKey || "Revoke", person.identity, "danger-secondary", { "data-lease-id": loan.lease_id })
          );
          loanActions.push(action("lend-key-to-person", copy.lendKeyAction || "Lend AI key", person.identity, "secondary"));
          rows.push({
            id: `${person.identity}-key-leases`,
            title: copy.lentKeysTitle || "Lent AI keys",
            detail: loanSummary,
            trailing: loanActions,
            setting: true,
          });
        }
        rows.push({
            id: `${person.identity}-block`,
            title: (copy.blockTitle || "Block {name}").replace("{name}", person.name),
            detail: copy.blockSupporting || "Stops everything from them, including unused invitations. They stay blocked until you unblock.",
            trailing: [action(person.blocked ? "unblock-person" : "block-person", person.blocked ? (copy.unblock || "Unblock") : (copy.blockAction || copy.block || "Block").replace("{name}", person.name), person.identity, person.blocked ? "secondary" : "danger-secondary")],
            setting: true,
          });
      }
      if (person.relationship === "remembered" || !person.relationship) {
        rows.push({
          id: `${person.identity}-connect`,
          title: copy.rememberingIsNotConnecting || "Remembering is not connecting",
          detail: copy.rememberingIsNotConnectingBody || "A verified document proved this name. Invite them when you want to exchange documents.",
          trailing: [action("create-invitation", copy.invite || copy.createInvitation || "Invite", person.identity, "primary")],
          setting: true,
        });
        rows.push({
          id: `${person.identity}-remove`,
          title: copy.removePerson || "Remove from People",
          trailing: [action("remove-person", copy.removePerson || "Remove from People", person.identity, "danger-secondary")],
          setting: true,
        });
      }
      return {
        label: person.name,
        status: ui.badge(relationshipStatus(person).text, relationshipStatus(person).variant),
        toolbar: ui.Signal.actionGroup({
          document: ui.document,
          actions: [ui.action("back-to-people", copy.backToPeople || "Back to people", "quiet")],
        }),
        content: [
          ui.facts([
            [copy.connectedSince || "Connected since", person.connectedAt || "—"],
            [copy.lastExchange || "Last successful exchange", person.lastExchangeAt || "—"],
            [copy.signingFingerprint || "Signing fingerprint", ui.Signal.fingerprint({ document: ui.document, value: person.fingerprint || person.identity, label: copy.signingFingerprint || "Signing fingerprint" })],
          ], { density: "compact", inset: true }),
          ui.records(rows, null, { embedded: true }),
          exchangeRecords(person),
        ],
      };
    }

    // REQ-PAP-395 / DET-PAP-395 (issue #1481): one column each for the
    // identities, the shown identity's people and the chosen person. The outer
    // split folds its identity column into the switcher at 1280px and below;
    // the inner split shows one column at a time at 960px and below.
    const shown = identities.find((item) => item.fingerprint === selected) || identities.find((item) => item.active) || identities[0] || null;
    const people = shown ? (Array.isArray(shown.people) ? shown.people : shown.active ? (model.people || []) : []) : [];
    const selectedPerson = people.find((person) => person.identity === model.selectedPersonIdentity) || people[0] || null;
    const selectedPersonId = selectedPerson ? selectedPerson.identity : null;
    const peopleView = model.peopleView === "person" && selectedPerson ? "person" : "list";
    const identityState = (identity) => identity.active
      ? { text: copy.inUse || "In use", variant: "success" }
      : identity.retired ? { text: copy.retired || "Retired", variant: "outline" } : null;
    const newIdentityButton = (extra) => ui.Signal.iconButton({
      document: ui.document, variant: "quiet", symbol: "add",
      label: copy.newIdentity || "New identity", title: copy.newIdentity || "New identity",
      disabled: Boolean(model.busy),
      attributes: { "aria-haspopup": "dialog", "data-dialog-action": "new-identity", ...(extra || {}) },
    });
    const identityList = ui.records(identities.map((identity) => ({
      id: `identity-${identity.fingerprint}`,
      title: identity.name,
      status: identityState(identity),
      interactive: true,
      selected: shown && identity.fingerprint === shown.fingerprint,
      attributes: {
        role: "option",
        "aria-selected": shown && identity.fingerprint === shown.fingerprint ? "true" : "false",
        ...(shown && identity.fingerprint === shown.fingerprint ? { "aria-current": "true" } : {}),
        "data-dialog-action": "select-identity",
        "data-identity-fingerprint": identity.fingerprint,
      },
    })), { title: copy.noIdentities || "No identities", supporting: copy.noIdentitiesSupporting || "Create an identity to begin." }, { embedded: true, attributes: { role: "listbox", "aria-label": copy.identities || "Identities" } });
    const switcher = ui.Signal.node("span", {
      document: ui.document,
      className: "dialog-split-view__fold-replacement",
      attributes: { "data-people-switcher": "" },
      content: [
        ui.Signal.field({
          document: ui.document, tagName: "select", label: copy.identities || "Identities", disabled: Boolean(model.busy),
          content: identities.map((identity) => {
            const option = ui.Signal.node("option", { document: ui.document, text: identity.active ? `${identity.name} · ${copy.inUse || "In use"}` : identity.retired ? `${identity.name} · ${copy.retired || "Retired"}` : identity.name, attributes: { value: identity.fingerprint } });
            option.selected = Boolean(shown && identity.fingerprint === shown.fingerprint);
            return option;
          }),
          attributes: { "data-dialog-action": "switch-identity" },
        }),
        newIdentityButton(),
      ],
    });
    const actions = shown ? [
      switcher,
      !shown.active && !shown.retired ? ui.action("activate-identity", (copy.useNamed || "Use {name}").replace("{name}", shown.name), "primary", Boolean(model.busy), { "data-identity-fingerprint": shown.fingerprint }) : null,
      shown.retired ? null : ui.action("create-invitation", copy.createInvitation || "Invite someone", shown.active ? "primary" : "secondary", Boolean(model.busy)),
      shown.retired ? null : ui.action("use-invitation", copy.useInvitation || "Accept invite", "secondary", Boolean(model.busy)),
      ui.action("identity-settings", copy.identitySettings || "Identity settings", "quiet", Boolean(model.busy), { "aria-haspopup": "dialog", "data-identity-fingerprint": shown.fingerprint }),
    ].filter(Boolean) : [newIdentityButton()];
    const detail = selectedPerson ? personDetail(selectedPerson) : null;
    const emptyPeople = shown && shown.retired
      ? { title: copy.retiredEmpty || "Nothing to show", supporting: copy.retiredEmptySupporting || "A retired identity keeps no connections." }
      : { title: copy.nobodyHere || "Nobody here yet", supporting: copy.nobodyHereSupporting || "Invite someone you write with. Once they accept, they appear here." };
    const backToPeople = ui.Signal.actionGroup({
      document: ui.document,
      align: "start",
      actions: [ui.action("back-to-people", copy.backToPeople || "Back to people", "quiet", false, { "data-compact-back": "" })],
    });
    const inner = ui.Signal.dialogSplitView({
      document: ui.document,
      attributes: { "data-compact-view": peopleView === "person" ? "detail" : "list" },
      navigationLabel: copy.yourPeople || "Your people",
      navigationContent: ui.records(people.map(personRecord), emptyPeople, { embedded: true }),
      navigationAttributes: { "aria-label": copy.yourPeople || "Your people", "data-people-list": "" },
      toolbar: detail ? backToPeople : null,
      detailLabel: detail ? detail.label : null,
      detailTrailing: detail ? detail.status : null,
      detailContent: detail ? detail.content : (shown && shown.retired ? [] : ui.Signal.dialogBody({ document: ui.document, inset: true, content: ui.card({
        title: copy.inviteHead || "Invite someone you write with",
        supporting: copy.nobodyHereSupporting || "Invite someone you write with. Once they accept, they appear here.",
        actions: [ui.action("show-how-connecting", copy.howConnecting || "How connecting works", "quiet")],
      }) })),
      detailAttributes: selectedPerson ? { "data-person-detail": "", "data-person-identity": selectedPerson.identity } : { "data-person-detail": "" },
      detailTransition: model.personRouteTransition || null,
    });

    return ui.shell({
      id: "people-dialog",
      eyebrow: copy.eyebrow || "People",
      title: copy.title || "People",
      feedback: model.feedback || null,
      attributes: { "data-people-view": peopleView },
      content: [ui.split({
        attributes: { "data-fold": "wide" },
        navigationLabel: copy.identities || "Identities",
        navigationTrailing: newIdentityButton(),
        navigationContent: identityList,
        navigationAttributes: { "aria-label": copy.identities || "Identities", "data-people-identities": "" },
        toolbar: ui.Signal.actionGroup({ document: ui.document, actions }),
        detailContent: inner,
      })],
      actions: [],
    });
  });
})(typeof window !== "undefined" ? window : globalThis);
