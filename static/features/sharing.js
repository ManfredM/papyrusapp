  // CONFORMANCE: REQ-PAP-229 / UT-PAP-436 — Document Sharing is the shared
  // Version 2 composition over live document, identity, inbox, review, and
  // delivery data; this adapter owns only state and semantic callbacks.
  // COUNTEREXAMPLE: a legacy footer/snackbar/tab subtree survives, fixture
  // people appear live, or Send/Publish binds through presentation anatomy.
  let peersDialog = el('peers-dialog');
  // REQ-PAP-399 / DET-PAP-399 (issue #1565): Sharing is a workspace. `var`, so
  // the shell's rail can read it before this fragment has run.
  var sharingVisible = false;
  const sharingHost = el('sharing-workspace');
  let chatDrawerBeforeSharing = false;
  let peerFeedback = null;
  let sharingSelectedSection = 'shared';
  let sharingIdentityName = t('identity.unnamed');
  let sharingIdentityDisplayName = t('identity.unnamed');
  let sharingProjection = { inbox: [], reviews: [], shared: [] };
  let sharingRecordActions = { inbox: new Map(), review: new Map() };
  let sentDrops = [];
  let dropAiModels = [];
  let dropStoreConnected = false;
  let dropStoreError = null;
  let dropSenderName = null;
  let dropPollBusy = false;

  function sharingCopy() {
    return {
      title: t('header.communications'),
      inbox: t('peer.tabInbox'), reviews: t('peer.tabReviews'), sent: t('share.tabSent'),
      send: t('share.sendCurrentTo'), publish: t('peer.publishCurrent'),
      sendFillIn: t('drop.sendToFillIn'),
      open: t('action.open'), openReview: t('share.openReview'), reject: t('action.reject'),
      olderVersions: t('share.olderVersions'),
      inboxEmptyTitle: t('share.inboxEmpty'), inboxEmptySupporting: t('share.inboxEmptyDetail'),
      reviewsEmptyTitle: t('share.noReviews'), reviewsEmptySupporting: t('share.noReviewsDetail'),
      sentEmptyTitle: t('share.sharedEmpty'), sentEmptySupporting: t('share.sharedEmptyDetail'),
      inboxTitle: t('peer.tabInbox'), reviewsTitle: t('peer.tabReviews'), sentTitle: t('share.tabSent'),
      inboxSupporting: t('share.inboxDecisionHelp'), reviewsSupporting: t('share.reviewDecisionHelp'),
      sentSupporting: t('share.sentHelp'),
    };
  }

  function sharingHeaderActions() {
    const actions = [
      { action: 'poll-drops', label: dropPollBusy ? t('drop.checkingReturns') : t('drop.checkReturns'), variant: 'secondary', disabled: dropPollBusy },
    ];
    if (current) {
      actions.unshift({ action: 'send-fill-in', label: t('drop.sendToFillIn'), variant: 'primary' });
    }
    return actions;
  }

  function sharingDialogActions() {
    const record = (type, action, dataset) => sharingRecordActions[type].get(dataset[`${type}Id`])?.[action]?.();
    return {
      'send-current': () => openSendRecipientDialog('send'),
      'send-fill-in': () => openFillReturnDropDialog(),
      'poll-drops': () => pollDrops(),
      'revoke-drop': ({ dataset }) => revokeDropById(dataset.dropId),
      'open-drop-doc': async ({ dataset }) => {
        if (!dataset.documentId) return;
        leaveSharing();
        await openDoc(dataset.documentId).catch(error => peerStatus(error.message, 'error'));
      },
      'publish-current': () => publishCurrentDocument(),
      'open-inbox': ({ dataset }) => record('inbox', 'open', dataset),
      'reject-inbox': ({ dataset }) => record('inbox', 'reject', dataset),
      'open-review': ({ dataset }) => record('review', 'open', dataset),
      'reject-review': ({ dataset }) => record('review', 'reject', dataset),
      'select-section': ({ dataset }) => {
        sharingSelectedSection = dataset.section || 'shared';
        if (sharingSelectedSection === 'inbox' || sharingSelectedSection === 'reviews') {
          markSharingSeen(sharingSelectedSection);
        }
        renderPeersDialog();
      },
    };
  }

  // Entering hides the conversation and the workspaces underneath; leaving
  // restores them, and the chat drawer returns as it was (as People does).
  function showSharingWorkspace(visible) {
    if (visible === sharingVisible) return;
    if (visible) chatDrawerBeforeSharing = document.body.classList.contains('chat-open');
    sharingVisible = visible;
    if (sharingHost) sharingHost.hidden = !visible;
    document.body.classList.toggle('sharing-workspace-open', visible);
    if (visible) setDrawers(false, false);
    else if (chatDrawerBeforeSharing) { chatDrawerBeforeSharing = false; setDrawers(false, true); }
    renderHeader();
    if (!visible) headerHooks.sharingLeft?.();
  }
  function leaveSharing() { showSharingWorkspace(false); }
  headerHooks.leaveSharing = () => leaveSharing();

  function renderPeersDialog({ open = false, selected } = {}) {
    const prior = peersDialog;
    const focusedSection = prior?.contains?.(document.activeElement)
      ? document.activeElement?.closest?.('[data-dialog-action="select-section"]')?.dataset?.section
      : null;
    sharingSelectedSection = selected || sharingSelectedSection || 'shared';
    peersDialog = window.PapyrusDialogControllers.transition(prior, {
      Signal, document, id: 'peers-dialog', state: sharingSelectedSection === 'inbox' ? 'Inbox' : sharingSelectedSection === 'reviews' ? 'Reviews' : 'Sent', mode: 'application',
      model: {
        presentation: 'workspace', selected: sharingSelectedSection,
        identityName: sharingIdentityName,
        caption: t('share.workingAs', { identity: sharingIdentityName }),
        inbox: sharingProjection.inbox, reviews: sharingProjection.reviews,
        shared: sharingProjection.shared,
        actions: sharingHeaderActions(),
        feedback: peerFeedback, copy: sharingCopy(),
      },
      actions: sharingDialogActions(),
    });
    if (focusedSection) {
      peersDialog.querySelector(`[data-dialog-action="select-section"][data-section="${focusedSection}"]`)?.focus();
    }
    if (open) showSharingWorkspace(true);
    return peersDialog;
  }

  function updateSharingIdentity(name) {
    sharingIdentityDisplayName = name || t('identity.unnamed');
    sharingIdentityName = sharingIdentityDisplayName;
    if (sharingVisible) renderPeersDialog();
  }

  // REQ-PAP-399: like People, the Sharing workspace renders when it is entered,
  // never at load, when Signal's static adoption still checks the page.
  // CONFORMANCE: REQ-PAP-229 / UT-PAP-435 — Remember Author renders only through
  // the shared Version 2 composition and retains exact artifact bytes only in
  // this memory-bound adapter until Add or dismissal settles.
  // COUNTEREXAMPLE: Close persists a peer, Add imports the document, or the
  // feature locates Button/Card/Field anatomy through presentation classes.
  let rememberAuthorDialog = el('remember-author-dialog');
  let pendingPeerArtifact = null;
  let rememberAuthorFeedback = null;
  let rememberAuthorDismissReturns = true;
  // DET-PAP-141 rev 2.223 (issue #309, revised by #316): the confirmation of a
  // delivery no longer has to be carried across the re-render the delivery
  // triggers. The send is made from the Sent section's picker, whose list is not
  // the list refreshPeers() replaces, so the badge is written on a node that
  // stays in the document and survives on its own.
  // Who may send to *me*, keyed by fingerprint (REQ-PAP-144). Distinct from
  // the peer registry, which answers whom I may send to.
  let connectionsByIdentity = new Map();
  // Invitations *this* profile issued. A used one is DET-PAP-136's evidence
  // that the redeemer may have opened the return direction while redeeming,
  // which is one of the two acts that keep a row out of the closed state.
  let issuedInvitations = [];
  let lastPeopleSignature = '';
  const { ADMITTED, UNTESTED, CLOSED } = window.PapyrusConnectionState;
  const SharingActivity = window.PapyrusSharingActivity;
  let sharingActivities = [], sharingActivityWarning = null;
  let sendCandidates = [], sendSelection = new Set(), sendSelectionKey = '';
  let sendPurpose = 'send', sendPublicationTarget = null;
  let sendFilter = '', sendFeedback = null, sendBusy = false;
  const sharingNotification = PapyrusSharingNotification.create(localStorage);
  const formatFileSize = PapyrusPresentationFormat.fileSize;
  const projectSourceAccess = PapyrusSourceAccess.project;
  function peerStatus(message = '', kind = 'info') {
    peerFeedback = message ? { text: message, kind } : null;
    if (sharingVisible) renderPeersDialog();
    // Connection work now runs from the People dialog while document work runs
    // from the sharing dialog, and one refresh feeds both. Reporting to both
    // is what keeps a failure visible wherever the user actually is.
    peopleStatus(message, kind);
  }
  // The People dialog has its own status line: connection actions are started
  // there now, and a message shown in a dialog the user is not looking at is
  // the same as no message at all.
  function peopleStatus(message = '', kind = 'info') {
    peopleFeedback = message ? { text: message, kind } : null;
    if (peopleVisible && !peopleLoading) renderPeopleDialog();
  }
  function shortIdentity(value) { return value ? value.slice(0, 12) + '…' + value.slice(-8) : t('peer.unknownIdentity'); }
  /// One snackbar painter for the dialogs added by REQ-PAP-149/150, matching
  /// the treatment `peerStatus` already applies to the sharing dialog.
  function snack(node, message = '', kind = 'info') {
    node.textContent = message;
    node.hidden = !message;
    if (message) node.dataset.kind = kind;
    else delete node.dataset.kind;
  }
  function formatDate(value) {
    const parsed = new Date(value);
    return Number.isNaN(parsed.getTime()) ? String(value || '') : fmtDateTime(parsed);
  }
  // REQ-PAP-160: actor-explicit capability pills use canonical badge geometry.
  function doorChip(direction, state, text) {
    const label = Signal.node('span', '', text);
    const chip = Signal.badge({
      content: label,
      variant: state === 'open' ? 'success' : 'outline',
      className: 'door',
    });
    chip.dataset.direction = direction;
    return chip;
  }
  function renderSharingNotification() {
    const attentionState = sharingNotification.snapshot();
    if (!attentionState.initialized) return;
    const { newDocuments, newReviews, total } = attentionState;
    const documentLabel = t('share.newDocuments', { count: newDocuments });
    const reviewLabel = t('share.newReviews', { count: newReviews });
    // The variant interpolates the base label rather than repeating it, so
    // renaming the button cannot leave this line stating the old name.
    let label = total
      ? t('share.peersButtonWithNews', {
        label: t('header.communications'), documents: documentLabel, reviews: reviewLabel,
      })
      : t('header.communications');
    const queueJobs = Array.isArray(sharingActivities) ? sharingActivities : [];
    const attention = queueJobs.filter(job => job && (
      job.state === 'waiting' || job.state === 'sending' || job.state === 'still_trying'
    )).length;
    const stopped = queueJobs.filter(job => job && job.state === 'cannot_complete').length;
    if (attention || stopped) {
      label += '. ' + (stopped
        ? t('share.activityFailedSummary', { count: stopped })
        : t('share.activityActiveSummary', { count: attention }));
    }
    updateHeader({
      sharing: { newCount: total ? attentionState.badge : 0 },
      peers: { label },
    });
  }
  function updateSharingNotification(inbox, reviews) {
    sharingNotification.update(inbox, reviews);
    renderSharingNotification();
  }
  function markSharingSeen(name) {
    sharingNotification.mark(name);
    renderSharingNotification();
  }
  // REQ-PAP-140: the cross-identity arrival token. Opaque by design — when it
  // changes, some non-active identity received a document; which one, and
  // what, is deliberately not said. The first poll only records the baseline.
  let lastArrivalToken = null;
  // DET-PAP-151 (issue #363): a ride-along read that fails is *unknown*, never
  // empty, and never anybody else's problem. Reporting it as empty would clear
  // that resource's seen-set and re-announce every existing item the moment the
  // fault cleared; letting it reject would take the sibling surfaces down, which
  // is exactly what a permanent 500 on /reviews did to the microphone.
  async function pollResource(path) {
    try {
      return await api(path);
    } catch (error) {
      // Visible without a curl: diagnosing this took reading the API by hand.
      console.warn(`Papyrus: ${path} could not be read this tick`, error);
      return null;
    }
  }
  async function refreshSharingNotification() {
    // Still gathered concurrently — the fault was never the gather, it was that
    // only one member of it was guarded. Every member is guarded now, so the
    // all-settles by construction and the tick still costs one round trip.
    const [inbox, reviews, arrivals, dictation] = await Promise.all([
      pollResource('/inbox'), pollResource('/reviews'),
      pollResource('/identities/arrivals'),
      // The existing poll cadence is exactly the "appears without a reload"
      // interval of REQ-PAP-168.
      pollResource('/dictation'),
      current && current.id && typeof pollEntryFollow === 'function'
          && (typeof documentEventStreamConnected !== 'function' || !documentEventStreamConnected(current.id))
        ? pollEntryFollow(current.id).catch(() => null)
        : Promise.resolve(null),
      current && current.id && typeof pollConversationFollow === 'function'
          && (typeof documentEventStreamConnected !== 'function' || !documentEventStreamConnected(current.id))
        ? pollConversationFollow(current.id).catch(() => null)
        : Promise.resolve(null),
    ]);
    if (dictation) renderDictationStatus(dictation);
    if (arrivals && typeof arrivals.token === 'string') {
      if (lastArrivalToken !== null && arrivals.token !== lastArrivalToken) {
        status(t('identity.otherArrival'));
      }
      lastArrivalToken = arrivals.token;
    }
    updateSharingNotification(inbox, reviews);
  }
  async function refreshConnections() {
    const [connections, invitations, requests] = await Promise.all([
      api('/connections'), api('/invitations'), api('/requests'),
    ]);
    connectionsByIdentity = new Map(connections.map(item => [item.identity, item]));
    issuedInvitations = invitations;
    peopleProjection.connections = connectionsByIdentity;
    peopleProjection.invitations = invitations;
    peopleProjection.requests = requests;
    return { connections, invitations, requests };
  }
  // REQ-PAP-119 / DET-PAP-091: the Sent section — the complete share history in
  // two switchable groupings. "By document": which peers received each
  // document (latest version each, out-of-date marked) plus its saved and
  // emailed copies. "By peer": which documents each peer received. Groups are
  // design-system disclosures so many documents and many peers stay compact.
  // Permanently deleting a document purges its history — a record without its
  // document cannot say what was shared, so nothing unnameable is listed.
  // The open document's share view (REQ-PAP-119) and the cross-document
  // overview. Since issue #316 the overview is read for outbound evidence
  // alone (DET-PAP-136) — the Sent section renders only the open document.
  let shareInfoForCurrent = null;
  let sharedOverview = null;
  /// Identities a delivery has ever landed with (DET-PAP-125).
  let peerHasEverReceived = new Set();
  // REQ-PAP-119 rev 2.133 / DET-PAP-143: the Sent section speaks about the open
  // document and nothing else. The cross-document groupings it replaces moved
  // onto the person (REQ-PAP-160), which is where "what have we exchanged"
  // is actually asked.
  function dropStatusPresentation(status) {
    switch (status) {
      case 'opened': return [t('drop.status.opened'), 'info'];
      case 'returned': return [t('drop.status.returned'), 'info'];
      case 'picked_up': return [t('drop.status.pickedUp'), 'success'];
      case 'revoked': return [t('drop.status.revoked'), 'outline'];
      case 'expired': return [t('drop.status.expired'), 'warning'];
      case 'locked': return [t('drop.status.locked'), 'warning'];
      default: return [t('drop.status.waiting'), 'outline'];
    }
  }
  function projectSharedRecords(peersByIdentity) {
    const info = shareInfoForCurrent;
    const peerName = identity => {
      const known = peersByIdentity.get(identity);
      return (known && known.label.trim()) || shortIdentity(identity);
    };
    const deliveries = current ? (info?.deliveries ?? []) : [];
    const recipients = current ? (info?.peers ?? []) : [];
    const records = [];
    // One entry per recipient, carrying the version that peer actually holds.
    for (const received of recipients) {
      const name = peerName(received.identity);
      const stale = Number.isInteger(info?.current_version)
        && Number.isInteger(received.version) && received.version < info.current_version;
      const description = stale
        ? t('share.peerOutOfDateAria', {
          peer: name, title: current.title, version: received.version, current: info.current_version,
        })
        : t('share.peerHasVersionAria', { peer: name, title: current.title, version: received.version });
      records.push({
        id: `peer-${received.identity}-${received.version}`,
        at: received.at,
        title: name,
        detail: received.at ? fmtDateTime(new Date(received.at)) : '',
        status: t('share.peerHasVersion', { version: received.version }),
        variant: stale ? 'caution' : 'success',
        attributes: { title: description },
      });
    }
    for (const delivery of deliveries) {
      if (delivery.channel === 'peer') continue;
      records.push({
        id: `${delivery.channel}-${delivery.at}-${delivery.version}`,
        at: delivery.at,
        title: delivery.channel === 'download' ? delivery.directory : t('share.eventEmailAria'),
        detail: fmtDateTime(new Date(delivery.at)),
        status: t('verify.version', { version: delivery.version }),
        variant: 'info',
        attributes: {
          'aria-label': delivery.channel === 'download'
            ? `${t('share.eventDownloadAria')} — ${delivery.directory}`
            : t('share.eventEmailAria'),
        },
      });
    }
    for (const drop of sentDrops) {
      const [statusText, statusVariant] = dropStatusPresentation(drop.status);
      const modeLabel = drop.edit_mode === 'fill_open_parts' ? t('drop.modeFillOpen') : t('drop.modeFullEdit');
      const aiDetail = drop.ai_enabled
        ? t('drop.aiTurnsSummary', { used: drop.ai_turns_used || 0, max: drop.ai_max_turns || 0, model: drop.ai_model || '' })
        : null;
      const canRevoke = drop.status === 'waiting' || drop.status === 'opened';
      const trailing = [];
      if (drop.document_id) {
        trailing.push(Signal.button({
          document,
          text: t('action.open'),
          variant: 'quiet',
          attributes: { 'data-dialog-action': 'open-drop-doc', 'data-document-id': drop.document_id },
        }));
      }
      if (canRevoke) {
        trailing.push(Signal.button({
          document,
          text: t('drop.revoke'),
          variant: 'quiet',
          attributes: { 'data-dialog-action': 'revoke-drop', 'data-drop-id': drop.drop_id },
        }));
      }
      records.push({
        id: `drop-${drop.drop_id}`,
        at: drop.created_at,
        title: [drop.title, drop.recipient_label].filter(Boolean).join(' · '),
        detail: [modeLabel, aiDetail, drop.created_at ? fmtDateTime(new Date(drop.created_at)) : ''].filter(Boolean).join(' · '),
        status: statusText,
        variant: statusVariant,
        trailing: trailing.length ? trailing : null,
        listAttributes: { 'data-drop-id': drop.drop_id, 'data-drop-status': drop.status },
      });
    }
    records.sort((a, b) => (b.at ? Date.parse(b.at) : 0) - (a.at ? Date.parse(a.at) : 0));
    return records;
  }
  // REQ-PAP-149 / DET-PAP-126: inviting is two steps, and the second hands
  // over a written message rather than a bare token. The message is assembled
  // as a pure function of its inputs so it can be tested without a DOM.
  let inviteDialog = el('invite-dialog');
  let redeemDialog = el('redeem-dialog');
  let askDialog = el('ask-dialog');
  let issuedInvitation = null;
  let inviteDraft = { personName: '', email: '', days: 7, feedback: null, busy: false };
  let redeemDraft = { invitation: '', personName: '', complete: false, reciprocated: false, feedback: null, busy: false };
  let askTarget = null;
  let askDraft = { note: '', feedback: null, busy: false };
  const { handoffMessage, mailtoUrl } = window.PapyrusInvitationHandoff;

  function currentHandoff() {
    if (!issuedInvitation) return '';
    return handoffMessage(t, {
      name: inviteDraft.personName,
      token: issuedInvitation.invitation,
      expires: formatDate(issuedInvitation.expires_at),
      askBack: false,
    });
  }
  function connectionDialogCopy() {
    return {
      invite: t('connect.inviteEyebrow'), writeEmail: t('connect.writeEmail'),
      copyMessage: t('connect.copyMessage'), copyInvitation: t('connect.copyTokenOnly'),
      saveInvitation: t('connect.saveInvitation'), create: t('connect.createInvitation'),
      invitation: t('connect.redeemTokenAria'), name: t('connect.redeemNameLabel'),
      accept: t('connect.accept'), connectedWith: t('connect.connectedWith'),
      goToPeople: t('connect.goToPeople'), sendInvitation: t('connect.sendInvitation'),
      sendInvitationCaption: t('connect.sendInvitationCaption'),
      moreWays: t('connect.moreWays'), copyInvitationOnly: t('connect.copyInvitationOnly'),
      saveInvitationFile: t('connect.saveInvitationFile'),
      lifetimeDisclosure: t('connect.lifetimeDisclosure'), lifetimeTitle: t('connect.lifetimeTitle'),
      oneUseDays: t('connect.oneUseDays', { days: inviteDraft.days || 7 }),
      done: t('connect.done'),
      note: t('connect.askNoteLabel'), notePlaceholder: t('connect.askNotePlaceholder'),
      noteSupporting: t('connect.askNoteCount', { max: 140 }),
      warningTitle: t('connect.askWarnTitle'), warning: t('connect.askWarnBody'),
      caution: t('connect.askCaution'), send: t('connect.askSend'),
    };
  }
  function renderInviteDialog(forceOpen = false) {
    const previous = inviteDialog;
    const reopen = forceOpen || Boolean(previous.open);
    inviteDialog = window.PapyrusDialogControllers.transition(previous, {
      Signal, document, id: 'invite-dialog', state: issuedInvitation ? 'Invitation ready' : 'Before creation', mode: 'application',
      model: {
        className: 'dialog--naming', closeLabel: t('action.close'), personName: inviteDraft.personName,
        email: inviteDraft.email, days: inviteDraft.days, ready: Boolean(issuedInvitation),
        message: currentHandoff(), feedback: inviteDraft.feedback, busy: inviteDraft.busy,
        copy: connectionDialogCopy(),
      }, actions: {
        name: ({ value }) => { inviteDraft.personName = value || ''; },
        email: ({ value }) => { inviteDraft.email = value || ''; },
        'set-lifetime': ({ dataset }) => { inviteDraft.days = Number(dataset.days) || 7; renderInviteDialog(); },
        create: createInvitation,
        'write-email': () => { window.location.href = mailtoUrl({ email: inviteDraft.email.trim(), subject: t('connect.emailSubject'), body: currentHandoff() }); },
        'copy-message': () => copyInvitationValue(currentHandoff(), 'connect.messageCopied'),
        'copy-invitation': () => copyInvitationValue(issuedInvitation?.invitation || '', 'connect.invitationCopied'),
        'save-invitation': saveInvitationFile,
        'done-invite': () => { inviteDialog.close(); },
        close: () => { issuedInvitation = null; inviteDraft = { personName: '', email: '', days: 7, feedback: null, busy: false }; },
      },
    });
    if (reopen && !inviteDialog.open) inviteDialog.showModal();
  }
  async function createInvitation() {
    inviteDraft.busy = true;
    renderInviteDialog();
    try {
      issuedInvitation = await api('/invitations', { method: 'POST', body: JSON.stringify({ days: inviteDraft.days }) });
      inviteDraft.feedback = { text: t('connect.invitationCreated'), kind: 'success' };
      await refreshPeers();
    } catch (error) { inviteDraft.feedback = { text: error.message, kind: 'error' }; }
    inviteDraft.busy = false;
    renderInviteDialog();
  }
  async function copyInvitationValue(value, okKey) {
    if (!value) return;
    try {
      await navigator.clipboard.writeText(value);
      inviteDraft.feedback = { text: t(okKey), kind: 'success' };
    } catch (_) { inviteDraft.feedback = { text: t('connect.invitationCopyManually'), kind: 'info' }; }
    renderInviteDialog();
  }
  function saveInvitationFile() {
    if (!issuedInvitation) return;
    const blob = new Blob([issuedInvitation.invitation], { type: 'text/plain' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url; link.download = 'papyrus-invitation.txt'; link.click();
    URL.revokeObjectURL(url);
  }
  function openInviteDialog(personIdentity = null) {
    issuedInvitation = null;
    const shownPeople = typeof shownPeopleFor === 'function' ? shownPeopleFor(selectedIdentityFingerprint) : peopleProjection.people;
    const person = shownPeople.find(entry => entry.identity === personIdentity)
      || peopleProjection.people.find(entry => entry.identity === personIdentity);
    inviteDraft = { personName: person?.name || '', email: '', days: 7, feedback: null, busy: false };
    renderInviteDialog(true);
  }

  function renderRedeemDialog(forceOpen = false) {
    const previous = redeemDialog;
    const reopen = forceOpen || Boolean(previous.open);
    redeemDialog = window.PapyrusDialogControllers.transition(previous, {
      Signal, document, id: 'redeem-dialog', state: redeemDraft.complete ? 'Connection created' : 'Paste invitation', mode: 'application',
      model: { className: 'dialog--naming', closeLabel: t('action.close'), ...redeemDraft, copy: connectionDialogCopy() },
      actions: {
        invitation: ({ value, dialog }) => {
          redeemDraft.invitation = value || '';
          const ready = Boolean(redeemDraft.invitation.trim()) && !redeemDraft.busy;
          const control = dialog.querySelector('[data-dialog-action="accept-invite"]');
          if (control) Signal.button.configure(control, { disabled: !ready });
        },
        name: ({ value }) => { redeemDraft.personName = value || ''; },
        'accept-invite': () => doRedeem(true),
        'show-people': () => { redeemDialog.close(); openPeopleDialog(); },
        close: () => { redeemDraft = { invitation: '', personName: '', complete: false, reciprocated: false, feedback: null, busy: false }; },
      },
    });
    if (reopen && !redeemDialog.open) redeemDialog.showModal();
  }
  function openRedeemDialog() {
    redeemDraft = { invitation: '', personName: '', complete: false, reciprocated: false, feedback: null, busy: false };
    renderRedeemDialog(true);
  }
  async function doRedeem(reciprocate) {
    if (!redeemDraft.invitation.trim()) return;
    try {
      await enqueueDelivery({
        kind: 'redeem',
        invitation: redeemDraft.invitation.trim(),
        reciprocate,
        requested_label: redeemDraft.personName.trim(),
        peer_label: redeemDraft.personName.trim(),
      });
      redeemDialog.close();
      peerStatus(t('connect.redeemedUsed'), 'info');
    } catch (error) { redeemDraft.busy = false; redeemDraft.feedback = { text: error.message, kind: 'error' }; renderRedeemDialog(); }
  }

  function renderAskDialog(forceOpen = false) {
    const previous = askDialog;
    const reopen = forceOpen || Boolean(previous.open);
    askDialog = window.PapyrusDialogControllers.transition(previous, {
      Signal, document, id: 'ask-dialog', state: 'Write request', mode: 'application',
      model: { className: 'dialog--naming', closeLabel: t('action.close'), targetName: askTarget?.name || '', title: t('connect.askTitleNamed', { name: askTarget?.name || t('review.documentAuthorLower') }), caption: t('connect.askLead', { name: askTarget?.name || t('review.documentAuthorLower') }), note: askDraft.note, feedback: askDraft.feedback, busy: askDraft.busy, copy: connectionDialogCopy() },
      actions: {
        note: ({ value }) => { askDraft.note = value || ''; },
        send: sendConnectionRequest,
        close: () => { askTarget = null; askDraft = { note: '', feedback: null, busy: false }; },
      },
    });
    if (reopen && !askDialog.open) askDialog.showModal();
  }
  function openAskDialog(identity, name) {
    askTarget = { identity, name };
    askDraft = { note: '', feedback: null, busy: false };
    renderAskDialog(true);
  }
  async function sendConnectionRequest() {
    if (!askTarget) return;
    const target = askTarget;
    try {
      await enqueueDelivery({
        kind: 'ask',
        peer: target.identity,
        peer_label: target.name,
        note: askDraft.note.trim(),
      });
      askDialog.close();
      peerStatus(t('connect.askSent', { name: target.name }), 'info');
    } catch (error) { askDraft.busy = false; askDraft.feedback = { text: error.message, kind: 'error' }; renderAskDialog(); }
  }

  renderInviteDialog();
  renderRedeemDialog();
  renderAskDialog();

  function scopedIdentityBase(identityFingerprint) {
    if (!identityFingerprint || (typeof isActiveIdentityFingerprint === 'function' && isActiveIdentityFingerprint(identityFingerprint))) {
      return '';
    }
    return '/identities/' + encodeURIComponent(identityFingerprint);
  }

  // REQ-PAP-143 / DET-PAP-117: block an identity (from a peer or a received
  // Inbox item) behind the shared destructive confirmation, or lift the block.
  async function blockIdentity(identity, label, identityFingerprint = null) {
    if (!(await appConfirm(t('peer.blockDetail'), t('peer.block'), t('action.cancel'), 'danger-primary', true, t('peer.blockTitle')))) return;
    const base = scopedIdentityBase(identityFingerprint);
    try {
      const blocked = await api(base + '/blocklist', {
        method: 'POST', body: JSON.stringify({ identity, label: label || '' }),
      });
      peerStatus(t('peer.blocked', { name: (blocked.label && blocked.label.trim()) || shortIdentity(identity) }), 'success');
      if (base && typeof refreshShownPeople === 'function') {
        await refreshShownPeople(identityFingerprint);
      } else {
        await refreshPeers();
      }
      // Issue #1481: the confirmation returns focus to a button inside People,
      // which the refresh's typing guard reads as interaction; an explicit
      // relationship change always redraws the list.
      if (peopleVisible) renderPeopleDialog();
    } catch (error) { peerStatus(error.message, 'error'); }
  }
  async function unblockIdentity(identity, label, identityFingerprint = null) {
    const base = scopedIdentityBase(identityFingerprint);
    try {
      await api(base + '/blocklist/' + encodeURIComponent(identity), { method: 'DELETE' });
      peerStatus(t('peer.unblocked', { name: (label && label.trim()) || shortIdentity(identity) }), 'success');
      if (base && typeof refreshShownPeople === 'function') {
        await refreshShownPeople(identityFingerprint);
      } else {
        await refreshPeers();
      }
      // Issue #1481: the confirmation returns focus to a button inside People,
      // which the refresh's typing guard reads as interaction; an explicit
      // relationship change always redraws the list.
      if (peopleVisible) renderPeopleDialog();
    } catch (error) { peerStatus(error.message, 'error'); }
  }
  async function disconnectPerson(identity) {
    try {
      await api('/connections/' + encodeURIComponent(identity), { method: 'DELETE' });
      peerStatus(t('connect.disconnected', { peer: peopleProjection.people.find(person => person.identity === identity)?.name || shortIdentity(identity) }), 'info');
      await refreshPeers();
      // Issue #1481: the confirmation returns focus to a button inside People,
      // which the refresh's typing guard reads as interaction; an explicit
      // relationship change always redraws the list.
      if (peopleVisible) renderPeopleDialog();
    } catch (error) { peerStatus(error.message, 'error'); }
  }
  async function forgetPerson(identity, identityFingerprint = selectedIdentityFingerprint) {
    const base = scopedIdentityBase(identityFingerprint);
    try {
      await (!base
        ? api('/peers/' + encodeURIComponent(identity), { method: 'DELETE' })
        : api(base + '/peers/' + encodeURIComponent(identity), { method: 'DELETE' }));
      if (base && typeof refreshShownPeople === 'function') {
        await refreshShownPeople(identityFingerprint);
      } else {
        await refreshPeers();
      }
    } catch (error) { peerStatus(error.message, 'error'); }
  }

  function projectPeopleRows({ peers = [], connections = [], inboxGroups = [], sharedPeers = [] } = {}) {
    const connectionsMap = connections instanceof Map
      ? connections
      : new Map((connections || []).map(item => [item.identity, item]));
    return (peers || []).map(peer => {
      const outbound = peer.outbound === ADMITTED || peer.outbound === UNTESTED || peer.outbound === CLOSED
        ? peer.outbound
        : CLOSED;
      const personToUser = peer.inbound === true;
      const userToPerson = outbound === ADMITTED || outbound === UNTESTED;
      const relationship = peer.relationship === 'connected' || peer.relationship === 'partly-connected'
        || peer.relationship === 'remembered'
        ? peer.relationship
        : 'remembered';
      const sharedDocuments = [];
      for (const group of (inboxGroups || []).filter(entry => entry.author === peer.identity)) {
        for (const version of group.versions || [group]) {
          sharedDocuments.push({
            direction: 'in',
            title: (group.title && group.title.trim()) || group.document_id,
            version: t('verify.version', { version: version.version }),
            at: version.received_at || group.received_at || '',
          });
        }
      }
      const sentHistory = (sharedPeers || []).find(entry => entry.identity === peer.identity);
      for (const delivery of sentHistory?.deliveries || []) {
        sharedDocuments.push({
          direction: 'out',
          title: delivery.title || delivery.document,
          version: t('verify.version', { version: delivery.version }),
          at: delivery.at || '',
        });
      }
      sharedDocuments.sort((a, b) => (b.at ? Date.parse(b.at) : 0) - (a.at ? Date.parse(a.at) : 0));
      for (const entry of sharedDocuments) entry.displayAt = entry.at ? formatDate(entry.at) : '';
      return {
        identity: peer.identity,
        name: peer.label || t('peer.unlabelled'),
        fingerprint: peer.identity,
        userToPerson,
        personToUser,
        relationship,
        receive: Boolean(personToUser) && connectionsMap.get(peer.identity)?.receive_suspended !== true,
        send: peer.send_suspended !== true,
        canUseInvitation: false,
        sharedDocuments,
        connectedAt: peer.admitted_at ? formatDate(peer.admitted_at) : '',
        lastExchangeAt: sharedDocuments[0]?.at ? formatDate(sharedDocuments[0].at) : '',
      };
    });
  }
  // REQ-PAP-229 / DET-PAP-202: the saved clear name accompanies, never replaces, identity.
  function inboxIdentitySignature(author, label) {
    const name = String(label || '').trim();
    return t('share.signature', { signature: name ? `${name} · ${author}` : author });
  }
  async function refreshPeers() {
    // The identity list feeds only the Blocked section's per-identity scope note
    // (REQ-PAP-143); it rides the same parallel batch, and its failure must
    // cost the note, never the dialog — hence the caught fallback to null.
    const [peers, inbox, inboxGroups, reviews, blocked, identityList, dropData] = await Promise.all([
      api('/peers'), api('/inbox'), api('/inbox/grouped'), api('/reviews'), api('/blocklist'),
      api('/identities').then(data => data.identities).catch(() => null),
      pollResource('/drops'),
    ]);
    if (dropData) {
      sentDrops = Array.isArray(dropData.drops) ? dropData.drops : [];
      dropAiModels = Array.isArray(dropData.ai_models) ? dropData.ai_models : [];
      dropStoreConnected = Boolean(dropData.store_connected);
      dropStoreError = typeof dropData.store_error === 'string' ? dropData.store_error : null;
      dropSenderName = typeof dropData.sender_name === 'string' && dropData.sender_name.trim()
        ? dropData.sender_name.trim()
        : null;
    }
    // Loaded before the peer rows render, because each row states whether that
    // identity may send to the user.
    try { await refreshConnections(); } catch (error) { peerStatus(error.message, 'error'); }
    // REQ-PAP-119: the open document's share view is what the Sent section shows.
    // The overview still feeds sent history on People rows and the Send
    // "recent" filter. Outbound and relationship come from GET /api/peers
    // (DET-PAP-136); a fetch failure is reported, never silently rendered as
    // "nothing shared".
    let shareInfo = null;
    shareInfoForCurrent = null;
    sharedOverview = null;
    try {
      if (current) shareInfo = await api('/documents/' + current.id + '/shares');
      shareInfoForCurrent = shareInfo;
      sharedOverview = await api('/shares');
    } catch (error) { peerStatus(error.message, 'error'); }
    updateSharingNotification(inbox, reviews);
    const peersByIdentity = new Map(peers.map(peer => [peer.identity, peer]));
    reviewPeersByIdentity = peersByIdentity;
    peerHasEverReceived = new Set(
      (sharedOverview?.peers ?? [])
        .filter(entry => (entry.deliveries ?? []).length)
        .map(entry => entry.identity),
    );
    peopleProjection.blocked = blocked;
    peopleProjection.people = projectPeopleRows({
      peers,
      connections: connectionsByIdentity,
      inboxGroups,
      sharedPeers: sharedOverview?.peers || [],
    });
    const signature = JSON.stringify(peopleProjection.people.map(person => [
      person.identity, person.name, person.relationship, person.receive, person.send,
    ]));
    if (peopleVisible && !peopleLoading) {
      const active = document.activeElement;
      const interacting = Boolean(active && peopleDialog.contains(active)
        && (active.matches('input, textarea, select, button') || active.isContentEditable));
      if (!interacting && signature !== lastPeopleSignature) renderPeopleDialog();
    }
    lastPeopleSignature = signature;
    const projectedInbox = [];
    const inboxActions = new Map();
    // REQ-PAP-138: one model record per document, latest version forward. The
    // shared composition owns the List item and older-version Disclosure.
    for (const group of inboxGroups) {
      const knownAuthor = peersByIdentity.get(group.author);
      const originName = knownAuthor?.label?.trim();
      const title = group.title && group.title.trim() ? group.title.trim() : group.document_id;
      const origin = originName || shortIdentity(group.author);
      const versions = group.versions || [group.latest];
      for (const version of versions) {
        const ret = version.drop_return || group.latest?.drop_return;
        inboxActions.set(version.name, {
          open: async () => {
            try {
              if (ret && ret.target_document_id) {
                const targetId = ret.target_document_id;
                await api('/inbox/' + encodeURIComponent(version.name), { method: 'DELETE' });
                leaveSharing();
                await refreshList().catch(() => {});
                await openDoc(targetId);
                await refreshPeers().catch(() => {});
                return;
              }
              // REQ-PAP-400 / DET-PAP-400 (issue #1574): the author chooses the
              // Library folder first; cancelling leaves the document waiting.
              const folder = await chooseImportFolder({ name: title });
              if (!folder) return;
              const imported = await api('/inbox/' + encodeURIComponent(version.name) + '/import', { method: 'POST' });
              if (folder.folderId) {
                await api('/documents/' + encodeURIComponent(imported.id) + '/folder', { method: 'PUT', body: JSON.stringify({ folder_id: folder.folderId }) });
              }
              leaveSharing();
              await refreshList();
              await openDoc(imported.id);
              status(t('share.importedImmutable'));
            } catch (error) { peerStatus(error.message, 'error'); }
          },
          reject: async () => {
            try {
              await api('/inbox/' + encodeURIComponent(version.name), { method: 'DELETE' });
              peerStatus(t(ret ? 'drop.notificationDismissed' : 'share.inboxRejected'), 'info');
              await refreshPeers();
            } catch (error) { peerStatus(error.message, 'error'); }
          },
        });
      }
      const record = (version) => {
        const ret = version.drop_return || group.latest?.drop_return;
        if (ret) {
          const ver = ret.upgraded_version ?? version.version ?? 1;
          return {
            id: version.name,
            title,
            origin: t('drop.returnedFrom', { recipient: ret.recipient_label }),
            detail: [
              t('verify.version', { version: ver }),
              t('drop.entriesCount', { count: ret.entries_count || 0 }),
              ret.note ? t('drop.noteSummary', { note: ret.note }) : null,
            ].filter(Boolean).join(' · '),
            size: formatFileSize(version.bytes),
            signature: `${ret.recipient_label} · ${t('drop.noAuthorSignature')}`,
            version: ver,
            openLabel: t('action.open'),
            rejectLabel: t('drop.dismissNotification'),
          };
        }
        return {
          id: version.name,
          title,
          origin: t('share.fromOrigin', { origin }),
          detail: t('verify.version', { version: version.version }),
          size: formatFileSize(version.bytes),
          signature: inboxIdentitySignature(group.author, knownAuthor?.label),
          version: version.version,
        };
      };
      projectedInbox.push({ ...record(group.latest), versions: versions.map(record) });
    }

    const projectedReviews = [];
    const reviewActions = new Map();
    for (const item of reviews.slice().reverse()) {
      const payload = item.envelope.payload;
      const knownReviewer = peersByIdentity.get(payload.commenter);
      const reviewer = knownReviewer?.label?.trim() || shortIdentity(payload.commenter);
      projectedReviews.push({
        id: payload.envelope_id,
        title: reviewer,
        detail: t('share.reviewDetail', {
          documentId: payload.source.document_id,
          version: payload.source.version,
          comments: t('review.commentCount', { count: payload.comments.length }),
        }),
        attributes: { title: payload.commenter },
      });
      reviewActions.set(payload.envelope_id, {
        open: async () => {
          try {
            await openReceivedReview(payload.envelope_id);
          } catch (error) { peerStatus(error.message, 'error'); }
        },
        reject: async () => {
          try {
            await api('/reviews/' + encodeURIComponent(payload.envelope_id), { method: 'DELETE' });
            peerStatus(t('share.reviewRejected'), 'info');
            await refreshPeers();
          } catch (error) { peerStatus(error.message, 'error'); }
        },
      });
    }

    const projectedShared = projectSharedRecords(peersByIdentity);
    sharingRecordActions = { inbox: inboxActions, review: reviewActions };
    sharingProjection = {
      inbox: projectedInbox,
      reviews: projectedReviews,
      shared: projectedShared,
    };
    if (sharingVisible) {
      renderPeersDialog();
      const selected = sharingSelectedSection;
      if (selected === 'inbox') markSharingSeen('inbox');
      if (selected === 'reviews') markSharingSeen('reviews');
    }
  }

  // REQ-PAP-197/198 / DET-PAP-177/178: the Modified pill opens one guarded
  // next-version confirmation. Audience projection stays in the DOM-free
  // SharingActivity module; this controller owns only rendering and ordering.
  let versionDialog = el('version-dialog');
  let versionContext = null;
  let versionPlan = [];
  let versionSelection = new Set();

  function versionStatus(message = '', kind = 'info') {
    if (!versionContext) return;
    versionContext.feedback = message ? { text: message, kind } : null;
    renderVersionPlan();
  }

  function renderVersionPlan() {
    if (!versionContext) return;
    const previous = versionDialog;
    const wasOpen = previous.open;
    const recipients = versionPlan
      .filter(recipient => recipient.unavailable_reason == null && versionSelection.has(recipient.fingerprint))
      .map(recipient => ({
        identity: recipient.fingerprint,
        name: recipient.name,
        detail: Number.isInteger(recipient.latest_version)
          ? t('version.received', { version: recipient.latest_version })
          : t('version.notReceived'),
      }));
    versionDialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'version-dialog',
      state: recipients.length ? 'Share new version' : 'Create version',
      mode: 'application',
      model: {
        className: 'dialog--naming',
        closeLabel: t('action.close'),
        title: t('version.title', { version: versionContext.nextVersion }),
        documentTitle: versionContext.documentTitle,
        currentVersion: versionContext.baseVersion == null
          ? t('version.initial') : t('verify.version', { version: versionContext.baseVersion }),
        nextVersion: versionContext.nextVersion,
        maintainedCopy: versionContext.maintainedCopy || t('version.notMaintained'),
        recipients,
        loading: versionContext.loading,
        busy: versionContext.busy,
        ready: versionContext.ready,
        feedback: versionContext.feedback,
        createLabel: t('version.create', { version: versionContext.nextVersion }),
        createAndShareLabel: t('version.createAndShare', { version: versionContext.nextVersion }),
        selectedLabel: t('version.selectedCount', { count: recipients.length }),
      },
      actions: {
        'remove-recipient'({ dataset }) { versionSelection.delete(dataset.recipientIdentity); renderVersionPlan(); },
        async 'add-people'() {
          if (versionContext?.busy) return;
          sendPurpose = 'version';
          versionDialog.close();
          await openSendRecipientDialog('version');
        },
        'create-version'() { return createVersion(); },
        close() {
          if (versionContext?.busy || sendPurpose === 'version') return;
          versionContext = null;
          versionPlan = [];
          versionSelection = new Set();
        },
      },
      dismiss: () => { if (!versionContext?.busy) versionDialog.close(); },
    });
    // While a creation is in flight, Escape must not discard it; otherwise
    // dismissal closes normally and the close action owns the cleanup.
    if (wasOpen && !versionDialog.open) versionDialog.showModal();
  }

  async function openVersionDialog() {
    if (!current) return;
    const documentId = current.id;
    try {
      await settleStateWrites(documentId);
    } catch (error) {
      status(error.message, true);
      return;
    }
    if (!current || current.id !== documentId) return;
    const state = documentVersionState({ document: current, publication: currentPublication, body: currentBody });
    if (state.kind !== 'initial' && state.kind !== 'modified') return;
    const baseVersion = state.kind === 'initial' ? null : state.version;
    versionContext = {
      documentId,
      documentTitle: current.title || t('docactions.untitled'),
      baseVersion,
      nextVersion: state.kind === 'initial' ? 0 : baseVersion + 1,
      loading: true,
      busy: false,
      ready: false,
      token: null,
      feedback: { text: t('version.loading'), kind: 'live' },
      maintainedCopy: t('version.notMaintained'),
    };
    versionPlan = [];
    versionSelection = new Set();
    renderVersionPlan();
    if (!versionDialog.open) versionDialog.showModal();
    try {
      await api('/documents/' + documentId);
      const [peers, shareInfo, blocked, exportRecord] = await Promise.all([
        api('/peers'),
        baseVersion == null ? Promise.resolve({ peers: [] }) : api('/documents/' + documentId + '/shares'),
        api('/blocklist'),
        baseVersion == null ? Promise.resolve(null) : api('/documents/' + documentId + '/exports'),
      ]);
      if (!versionDialog.open || !versionContext || versionContext.documentId !== documentId
          || !current || current.id !== documentId) return;
      versionContext.token = versionTokens.get(documentId) || null;
      if (!versionContext.token) throw new Error(t('version.stale'));
      versionContext.maintainedCopy = exportRecord
        ? t('version.maintained', { file: exportRecord.file, folder: exportRecord.directory })
        : t('version.notMaintained');
      const historical = new Set((shareInfo?.peers || []).map(recipient => recipient.identity));
      const candidates = new Map(peers.map(peer => [peer.identity, { ...peer }]));
      for (const entry of blocked) {
        if (!historical.has(entry.identity)) continue;
        candidates.set(entry.identity, {
          ...(candidates.get(entry.identity) || {}),
          ...entry,
          _versionEligibility: 'blocked',
        });
      }
      versionPlan = SharingActivity.planVersionRecipients(
        [...candidates.values()],
        shareInfo?.peers || [],
        peer => peer._versionEligibility === 'blocked' ? 'blocked' : (
          peer.outbound === ADMITTED || peer.outbound === UNTESTED || peer.outbound === CLOSED
            ? peer.outbound
            : CLOSED
        ),
      );
      versionSelection = baseVersion == null ? new Set() : new Set(
        versionPlan.filter(recipient => recipient.selected).map(recipient => recipient.fingerprint),
      );
      versionContext.loading = false;
      versionContext.ready = true;
      versionContext.feedback = null;
      renderVersionPlan();
    } catch (error) {
      if (!versionContext || versionContext.documentId !== documentId) return;
      versionContext.loading = false;
      versionContext.feedback = { text: error.message, kind: 'error' };
      renderVersionPlan();
    }
  }

  function closeVersionDialog() {
    if (versionContext?.busy) return;
    if (versionDialog.open) versionDialog.close();
    versionContext = null;
    versionPlan = [];
    versionSelection = new Set();
  }

  headerHooks.versionAction = () => openVersionDialog();
  async function createVersion() {
    const context = versionContext;
    if (!context || context.loading || context.busy || !context.ready || !current
        || current.id !== context.documentId) return;
    context.busy = true;
    context.feedback = { text: t('share.freezingSigning', { title: context.documentTitle }), kind: 'live' };
    renderVersionPlan();
    let published;
    try {
      const expectation = context.baseVersion == null
        ? 'expected_unpublished=true' : 'expected_version=' + context.baseVersion;
      published = await api(
        '/documents/' + context.documentId + '/publish?' + expectation,
        { method: 'POST', ifMatchToken: context.token },
      );
      if (publicationVersion(published) !== context.nextVersion
          || !Number.isInteger(published.index)) throw new Error(t('version.stale'));
    } catch (error) {
      if (error instanceof StaleDocumentError) {
        context.busy = false;
        versionDialog.close();
        versionContext = null;
        await handleStaleWrite(
          error,
          context.documentId,
          t('version.notCreated', { version: context.nextVersion }),
          null,
        );
        await refreshExportState().catch(() => {});
        return;
      }
      context.busy = false;
      context.feedback = { text: error.message, kind: 'error' };
      renderVersionPlan();
      return;
    }

    const selected = versionPlan.filter(recipient =>
      recipient.unavailable_reason == null && versionSelection.has(recipient.fingerprint));
    context.busy = false;
    versionDialog.close();
    versionContext = null;
    await refreshDocumentVersion().catch(() => {});
    await refreshExportState().catch(() => {});
    status(t('version.created', { version: context.nextVersion }));
    reportExport(published);
    if (!selected.length) {
      refreshPeers().catch(() => {});
      return;
    }
    for (const recipient of selected) {
      await enqueueDelivery({
        kind: 'send',
        peer: recipient.fingerprint,
        peer_label: recipient.name,
        document_id: context.documentId,
        document_title: context.documentTitle,
        version: context.nextVersion,
        publication_index: published.index,
      });
    }
  }
  browserI18n.listen(() => {
    if (!versionDialog.open || !versionContext) return;
    renderVersionPlan();
  });

  // REQ-PAP-178…180 / DET-PAP-163…164: document recipients stay findable even
  // when unavailable; one persisted operation owns every selected outcome and
  // outlives both dialogs.
  let sendDialog = el('send-dialog');
  function closeSendDialog() {
    sendDialog.close();
    sendPublicationTarget = null;
    if (sendPurpose !== 'version' || !versionContext) return;
    sendPurpose = 'send';
    renderVersionPlan();
    versionDialog.showModal();
  }

  let deliveryPoll = 0;
  let lastActivitySignature = '';
  let countdownTick = 0;
  async function loadSharingActivities() {
    const fingerprint = activeFingerprint;
    try {
      const data = await api('/deliveries');
      if (activeFingerprint !== fingerprint) return;
      // REQ-PAP-244: the visible review follows persisted comment states too.
      // Refresh before accepting this snapshot so a failed refresh retries.
      if (activitySignature(data.jobs || []) !== activitySignature(sharingActivities)) {
        await refreshLocalReviews();
        if (activeFingerprint !== fingerprint) return;
      }
      sharingActivities = data.jobs || [];
      sharingActivityWarning = null;
    } catch (error) {
      if (activeFingerprint !== fingerprint) return;
      sharingActivityWarning = error.message;
    }
    renderSharingActivity();
    if (!deliveryPoll) deliveryPoll = window.setInterval(() => { loadSharingActivities().catch(() => {}); }, 2000);
  }
  function activityStateKey(state) {
    if (state === 'waiting') return 'queued';
    return state;
  }
  function activityStateText(state) {
    return t('share.activityState.' + activityStateKey(state));
  }
  function sharingActivityVariant(state) {
    if (state === 'delivered') return 'success';
    if (state === 'cannot_complete' || state === 'failed') return 'error';
    if (state === 'still_trying' || state === 'unknown') return 'caution';
    return 'live';
  }
  function missingAddressing(detail) {
    const text = String(detail || '');
    return /no addressing information/i.test(text)
      || text === 'Papyrus does not know how to reach them.';
  }
  function deliveryDetailText(detail) {
    if (!detail) return '';
    return missingAddressing(detail) ? t('share.activityNoAddress') : String(detail);
  }
  function deliveryKindText(kind) {
    return t('share.deliveryKind.' + kind);
  }
  function activitySignature(jobs) {
    return JSON.stringify(jobs.map(job => [
      job.id, job.state, job.detail, job.attempt_count, job.attempted_at, job.created_at,
      job.peer_label, job.document_title,
    ]));
  }
  function formatNextTry(iso) {
    const when = Date.parse(iso);
    if (Number.isNaN(when)) return formatDate(iso);
    const delta = Math.round((when - Date.now()) / 1000);
    if (delta <= 0) return t('share.activityNextTryNow');
    if (delta < 60) return t('share.activityNextTryInSeconds', { count: delta });
    return t('share.activityNextTryInMinutes', { count: Math.max(1, Math.round(delta / 60)) });
  }
  function deliveryFacts(job) {
    const facts = [];
    if (job.created_at) facts.push([t('share.activityInitiated'), formatDate(job.created_at)]);
    if (job.attempted_at) facts.push([t('share.activityLastTry'), formatDate(job.attempted_at)]);
    const count = Number(job.attempt_count) || 0;
    facts.push([t('share.activityTries'), count === 0 ? t('share.activityNotTried') : String(count)]);
    if ((job.state === 'waiting' || job.state === 'still_trying') && job.next_attempt_at
        && !missingAddressing(job.detail)) {
      facts.push([
        t('share.activityNextTry'),
        formatNextTry(job.next_attempt_at),
        { 'data-next-attempt-at': job.next_attempt_at, 'data-delivery-next': String(job.id) },
      ]);
    }
    return facts;
  }
  function tickDeliveryCountdowns(dialog, jobs) {
    if (!dialog) return;
    const byId = new Map((jobs || []).map(job => [String(job.id), job]));
    dialog.querySelectorAll('[data-delivery-next]').forEach(node => {
      const job = byId.get(node.getAttribute('data-delivery-next'));
      const iso = (job && job.next_attempt_at) || node.getAttribute('data-next-attempt-at');
      if (!iso) return;
      node.setAttribute('data-next-attempt-at', iso);
      node.textContent = formatNextTry(iso);
    });
  }
  function syncQueueCountdownTimer(dialog) {
    if (dialog && dialog.open) {
      if (!countdownTick) {
        countdownTick = window.setInterval(() => {
          const open = el('sharing-activity-dialog');
          if (!open || !open.open) {
            window.clearInterval(countdownTick);
            countdownTick = 0;
            return;
          }
          tickDeliveryCountdowns(open, sharingActivities);
        }, 1000);
      }
      return;
    }
    if (countdownTick) {
      window.clearInterval(countdownTick);
      countdownTick = 0;
    }
  }
  function renderSharingActivityDialog() {
    const previous = el('sharing-activity-dialog');
    const wasOpen = previous.open;
    const jobs = Array.isArray(sharingActivities) && sharingActivities.length && sharingActivities[0] && sharingActivities[0].kind
      ? sharingActivities
      : [];
    const signature = activitySignature(jobs);
    if (signature === lastActivitySignature) {
      if (wasOpen) tickDeliveryCountdowns(previous, jobs);
      return previous;
    }
    lastActivitySignature = signature;
    const activities = jobs.map(job => ({
      id: job.id,
      identity: job.peer,
      recipient: job.peer_label,
      kind: deliveryKindText(job.kind),
      version: job.version,
      detail: [job.document_title, deliveryDetailText(job.detail)].filter(Boolean).join(' · '),
      facts: deliveryFacts(job),
      status: activityStateText(job.state),
      variant: sharingActivityVariant(job.state),
      retryable: (job.state === 'still_trying' || job.state === 'waiting') && !missingAddressing(job.detail),
      cancelable: job.state === 'waiting' || job.state === 'sending' || job.state === 'still_trying'
        || job.state === 'cannot_complete',
    }));
    let dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'sharing-activity-dialog',
      state: activities.length ? 'Recent activity' : 'Empty',
      mode: 'application',
      model: {
        title: t('share.activityTitle'),
        feedback: sharingActivityWarning ? { kind: 'error', message: t('share.activityStorageWarning') } : null,
        activities,
        retryAll: activities.some(entry => entry.retryable),
        copy: {
          eyebrow: t('share.activityEyebrow'),
          empty: t('share.activityEmpty'),
          emptySupporting: t('share.activityEmptySupporting'),
          retry: t('share.retry'),
          retryAll: t('share.retryUnsettled'),
          retryFailed: t('share.retryUnsettled'),
          cancel: t('action.cancel'),
          version: t('reviewShare.version'),
        },
      },
      actions: {
        retry({ dataset }) { return retryDelivery(dataset.activityId); },
        cancel({ dataset }) { return cancelDelivery(dataset.activityId); },
        'retry-failed'() { return retryAllSharingActivity(); },
        close() {},
      },
      dismiss: ({ dialog }) => dialog?.close?.(),
    });
    if (wasOpen && !dialog.open) dialog.showModal();
    syncQueueCountdownTimer(dialog);
    return dialog;
  }
  function renderSharingActivity() {
    const jobs = Array.isArray(sharingActivities) ? sharingActivities : [];
    const attention = jobs.filter(job => job && (job.state === 'waiting' || job.state === 'sending' || job.state === 'still_trying' || job.state === 'cannot_complete')).length;
    updateHeader({
      sharing: { attentionCount: attention },
      outgoingQueue: { visible: attention > 0 },
    });
    renderSharingActivityDialog();
    renderSharingNotification();
  }
  async function enqueueDelivery(body) {
    const job = await api('/deliveries', { method: 'POST', body: JSON.stringify(body) });
    await loadSharingActivities();
    return job;
  }
  async function cancelDelivery(id) {
    if (!id) return;
    await api('/deliveries/' + encodeURIComponent(id) + '/cancel', { method: 'POST' });
    await loadSharingActivities();
  }
  async function retryDelivery(id) {
    await api('/deliveries/' + encodeURIComponent(id) + '/retry', { method: 'POST' });
    await loadSharingActivities();
  }
  async function retryAllSharingActivity() {
    await api('/deliveries/retry-unsettled', { method: 'POST' });
    await loadSharingActivities();
  }
  function renderSendDialog() {
    const previous = sendDialog;
    const wasOpen = Boolean(previous?.open);
    const readyIdentities = new Set(sendCandidates.filter(candidate => candidate.outbound !== CLOSED).map(candidate => candidate.peer.identity));
    for (const identity of sendSelection) if (!readyIdentities.has(identity)) sendSelection.delete(identity);
    const selected = sendCandidates.filter(candidate => candidate.outbound !== CLOSED && sendSelection.has(candidate.peer.identity));
    const version = Number.isInteger(sendPublicationTarget?.version)
      ? sendPublicationTarget.version
      : (currentPublication?.status === 'verified' ? publicationVersion(currentPublication) : null);
    // REQ-PAP-398 / DET-PAP-398 (issue #1481): the title names the document,
    // the caption says which version, who sends it and that Papyrus signs it,
    // and the button names who receives it.
    const documentTitle = current?.title || t('docactions.untitled');
    const caption = [
      Number.isInteger(version) ? t('verify.version', { version }) : null,
      t('share.fromIdentity', { identity: sharingIdentityDisplayName }),
      t('share.signsBeforeSending'),
    ].filter(Boolean).join(' · ');
    const names = selected.map(candidate => candidate.label);
    const confirmLabel = sendPurpose === 'version'
      ? t('version.addSelected', { count: selected.length })
      // Up to two people are named; more are counted (share.sendToMany).
      : names.length > 2 ? t('share.sendToMany', { count: names.length })
        : [t('share.sendToNobody'), t('share.sendToOne', { name: names[0] }), t('share.sendToTwo', { first: names[0], second: names[1] })][names.length];
    let next = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'send-dialog',
      state: selected.length ? 'Ready to send' : 'Choose recipients',
      mode: 'application',
      model: {
        className: 'dialog--naming',
        title: sendPurpose === 'version' ? t('share.chooseRecipients') : t('share.sendNamed', { title: documentTitle }),
        caption,
        documentTitle,
        version,
        identityLabel: sharingIdentityDisplayName,
        people: sendCandidates.map(candidate => ({
          identity: candidate.peer.identity,
          name: candidate.label,
          available: candidate.outbound !== CLOSED,
        })),
        selection: selected.map(candidate => candidate.peer.identity),
        filter: sendFilter,
        purpose: sendPurpose,
        allowFillIn: Boolean(current),
        busy: sendBusy,
        feedback: sendFeedback,
        confirmLabel,
        // The composition's other strings come from `dialogs.send-dialog.*`.
        copy: {
          sendToName: name => t('share.sendToOne', { name }),
          noMatch: t('share.noRecipientMatches'),
          sendFillIn: t('drop.sendToFillIn'),
        },
      },
      actions: {
        filter({ value }) {
          sendFilter = value;
          renderSendDialog();
          const replacement = sendDialog.querySelector('[data-dialog-action="filter"]');
          replacement?.focus();
          replacement?.setSelectionRange?.(sendFilter.length, sendFilter.length);
        },
        'toggle-recipient'({ checked, dataset }) {
          if (checked) sendSelection.add(dataset.recipientIdentity);
          else sendSelection.delete(dataset.recipientIdentity);
          renderSendDialog();
        },
        'send-fill-in'() { sendDialog.close(); openFillReturnDropDialog(); },
        'finish-connection'() { sendDialog.close(); openPeopleDialog(); },
        'manage-people'() { sendDialog.close(); openPeopleDialog(); },
        confirm() { return confirmSendSelection(); },
      },
      // Escape and titlebar close route through the registry's dismiss; in
      // version mode the picker returns its selection to Create Version.
      dismiss: () => closeSendDialog(),
    });
    sendDialog = next;
    if (wasOpen && !next.open) next.showModal();
    return next;
  }
  async function confirmSendSelection() {
    const selected = sendCandidates.filter(candidate => sendSelection.has(candidate.peer.identity) && candidate.outbound !== CLOSED);
    if (!selected.length) return;
    if (sendPurpose === 'version') {
      versionSelection = new Set(selected.map(candidate => candidate.peer.identity));
      sendPurpose = 'send';
      sendDialog.close();
      renderVersionPlan();
      versionDialog.showModal();
      return;
    }
    if (!current) return;
    sendBusy = true;
    renderSendDialog();
    try {
      for (const candidate of selected) {
        const isExact = Number.isInteger(sendPublicationTarget?.publication_index) && Number.isInteger(sendPublicationTarget?.version);
        await enqueueDelivery({
          kind: 'send',
          peer: candidate.peer.identity,
          peer_label: candidate.label,
          document_id: current.id,
          document_title: current.title || t('docactions.untitled'),
          version: isExact ? sendPublicationTarget.version : (currentPublication?.status === 'verified' ? publicationVersion(currentPublication) : null),
          ...(isExact ? { publication_index: sendPublicationTarget.publication_index } : {}),
        });
      }
      sendPublicationTarget = null;
      sendSelection.clear();
      sendDialog.close();
    } catch (error) {
      sendFeedback = { text: error.message, kind: 'error' };
    } finally {
      sendBusy = false;
      if (sendDialog.open) renderSendDialog();
    }
  }
  headerHooks.outgoingQueue = () => {
    renderSharingActivity();
    const dialog = el('sharing-activity-dialog');
    if (dialog && !dialog.open) dialog.showModal();
    syncQueueCountdownTimer(dialog);
  };
  async function openSendRecipientDialog(purpose = 'send', publicationTarget = null) {
    if (!current) { peerStatus(t('share.openBeforeSending'), 'error'); return; }
    sendPurpose = purpose;
    sendPublicationTarget = publicationTarget || null;
    sendFeedback = null;
    sendBusy = false;
    sendFilter = '';
    const contextKey = activeFingerprint + ':' + current.id;
    if (purpose === 'version') {
      sendSelection = new Set(versionSelection);
    } else if (sendSelectionKey !== contextKey) {
      sendSelection.clear();
      sendSelectionKey = contextKey;
    }
    sendCandidates = [];
    try {
      const peers = await api('/peers');
      sendCandidates = peers.map(peer => {
        const outbound = peer.outbound === ADMITTED || peer.outbound === UNTESTED || peer.outbound === CLOSED
          ? peer.outbound
          : CLOSED;
        return { peer, outbound, label: peer.label || t('peer.unlabelled'), recent: peerHasEverReceived.has(peer.identity) };
      }).sort((a, b) => (a.outbound === CLOSED) - (b.outbound === CLOSED) || a.label.localeCompare(b.label));
      const selectable = new Set(sendCandidates
        .filter(candidate => candidate.outbound !== CLOSED)
        .map(candidate => candidate.peer.identity));
      for (const identity of sendSelection) if (!selectable.has(identity)) sendSelection.delete(identity);
    } catch (error) { sendFeedback = { text: error.message, kind: 'error' }; }
    renderSendDialog();
    if (!sendDialog.open) sendDialog.showModal();
  }

  headerHooks.share = async () => {
    if (!current) return;
    const documentId = current.id;
    peerStatus();
    try {
      await settleStateWrites(documentId);
    } catch (error) {
      peerStatus(error.message, 'error');
      return;
    }
    if (!current || current.id !== documentId) return;
    await openSendRecipientDialog('send');
  };
  headerHooks.peers = async () => {
    peerStatus();
    // REQ-PAP-399: People, Settings and Sharing are never visible together.
    if (typeof settingsVisible !== 'undefined' && settingsVisible) {
      await headerHooks.leaveSettings?.();
      if (settingsVisible) return;
    }
    if (typeof peopleVisible !== 'undefined' && peopleVisible) headerHooks.leavePeople?.();
    // Issue #1731 (REQ-PAP-418): nor the Store.
    if (typeof storeVisible !== 'undefined' && storeVisible) headerHooks.leaveStore?.();
    renderPeersDialog({ open: true, selected: 'inbox' });
    peersDialog?.querySelector?.('[data-dialog-action="select-section"][data-section="inbox"]')?.focus();
    // SREQ-PAP-048: sharing is identity-sensitive — always show which
    // identity will introduce, sign, and send before the user acts.
    refreshIdentities().catch(() => {});
    try {
      await refreshPeers();
      if (dropStoreConnected && sentDrops.some(d => ['waiting', 'opened', 'returned'].includes(d.status))) {
        await pollDrops({ quiet: true });
      }
    } catch (error) { peerStatus(error.message, 'error'); }
  };

  async function pollDrops({ quiet = false } = {}) {
    if (dropPollBusy) return;
    dropPollBusy = true;
    if (!quiet) peerStatus(t('drop.checkingReturns'), 'live');
    renderPeersDialog();
    try {
      const result = await api('/drops/poll', { method: 'POST', body: '{}' });
      const pickedUp = Array.isArray(result?.picked_up) ? result.picked_up : [];
      const count = pickedUp.length;
      await refreshPeers();
      await refreshList().catch(() => {});
      if (current && (
        current.waiting_drop
        || pickedUp.some(item => item.drop_return?.target_document_id === current.id || item.document_id === current.id)
      )) {
        await openDoc(current.id).catch(() => {});
      }
      if (!quiet || count > 0) {
        peerStatus(
          count > 0 ? t('drop.returnedCount', { count }) : t('drop.noReturnsYet'),
          count > 0 ? 'success' : 'info',
        );
      }
    } catch (error) {
      if (!quiet) peerStatus(error.message, 'error');
    } finally {
      dropPollBusy = false;
      if (sharingVisible) renderPeersDialog();
    }
  }

  async function revokeDropById(dropId) {
    if (!dropId) return;
    try {
      const result = await api('/drops/' + encodeURIComponent(dropId) + '/revoke', { method: 'POST', body: '{}' });
      await refreshPeers();
      await refreshList().catch(() => {});
      if (current && (current.id === result?.drop?.document_id || current.waiting_drop?.drop_id === dropId)) {
        await openDoc(current.id).catch(() => {});
      }
      peerStatus(t('drop.revoked'), 'info');
    } catch (error) {
      peerStatus(error.message, 'error');
    }
  }

  async function openFillReturnDropDialog() {
    if (!current) {
      peerStatus(t('share.openBeforeSending'), 'error');
      return;
    }
    if (current.waiting_drop) {
      peerStatus(t('drop.waitingLockedError'), 'error');
      return;
    }
    const [dropsMeta] = await Promise.all([
      api('/drops').catch(() => null),
      !modelListings?.writing?.providers?.length && typeof loadModelListing === 'function'
        ? loadModelListing('writing').catch(() => null)
        : Promise.resolve(null),
    ]);
    if (dropsMeta) {
      dropStoreConnected = Boolean(dropsMeta.store_connected);
      dropStoreError = typeof dropsMeta.store_error === 'string' ? dropsMeta.store_error : null;
      dropAiModels = Array.isArray(dropsMeta.ai_models) ? dropsMeta.ai_models : [];
      dropSenderName = typeof dropsMeta.sender_name === 'string' && dropsMeta.sender_name.trim()
        ? dropsMeta.sender_name.trim()
        : null;
    }
    const hasSenderName = Boolean(dropSenderName && !/^[0-9a-f]{64}$/i.test(dropSenderName));
    const existing = document.getElementById('drop-send-dialog');
    if (existing) existing.remove();

    const docId = current.id;
    const docTitle = current.title || t('docactions.untitled');
    const bodySnapshot = typeof currentBody === 'string' ? currentBody : '';
    const hasMarks = bodySnapshot.includes('data-papyrus-open') || bodySnapshot.includes('data-papyrus-locked');

    const close = () => {
      if (dialog?.open) dialog.close();
      dialog?.remove();
    };

    const recipientInput = Signal.field({
      document,
      label: t('drop.recipientLabel'),
      placeholder: t('drop.recipientPlaceholder'),
      attributes: { id: 'drop-recipient-label', maxlength: '120', autocomplete: 'off' },
    });
    const modeSelect = Signal.field({
      document,
      tagName: 'select',
      label: t('drop.editModeLabel'),
      attributes: { id: 'drop-edit-mode' },
      content: [
        Object.assign(document.createElement('option'), { value: 'fill_open_parts', textContent: t('drop.modeFillOpen'), selected: hasMarks }),
        Object.assign(document.createElement('option'), { value: 'full_edit', textContent: t('drop.modeFullEdit'), selected: !hasMarks }),
      ],
    });
    const expirySelect = Signal.field({
      document,
      tagName: 'select',
      label: t('drop.expiryLabel'),
      attributes: { id: 'drop-expiry-days' },
      content: [7, 14, 30].map((days) =>
        Object.assign(document.createElement('option'), {
          value: String(days),
          textContent: t('drop.expiryDays', { days }),
          selected: days === 14,
        })
      ),
    });

    const HOSTED_DROP_PROVIDERS = new Set(['openai', 'anthropic', 'gemini', 'google', 'xai', 'moonshot', 'deepseek', 'ollama-cloud']);
    const Providers = window.PapyrusModelProviders;
    const canonicalDropProvider = (raw) => {
      const p = String(raw || '').trim().toLowerCase();
      return p === 'google' ? 'gemini' : p;
    };
    const isConcreteDropModelRef = (ref, row) => {
      if (!ref || !ref.includes('/')) return false;
      if (row?.automatic) return false;
      const tail = ref.slice(ref.indexOf('/') + 1);
      return Boolean(tail) && tail !== 'auto' && !tail.endsWith('-auto-router') && !tail.endsWith('-catalogue');
    };
    const configuredByProvider = new Map();
    for (const item of dropAiModels) {
      const prov = canonicalDropProvider(item?.provider);
      if (!HOSTED_DROP_PROVIDERS.has(prov)) continue;
      if (!configuredByProvider.has(prov)) configuredByProvider.set(prov, []);
      configuredByProvider.get(prov).push(item);
    }
    const hostedGroupsByProvider = new Map();
    for (const group of (modelListings?.writing?.providers || [])) {
      const rawProv = String(group?.provider || '').trim().toLowerCase();
      if (!HOSTED_DROP_PROVIDERS.has(rawProv) && !HOSTED_DROP_PROVIDERS.has(canonicalDropProvider(rawProv))) continue;
      if (Providers?.isLocalRuns?.(group.runs)) continue;
      const prov = canonicalDropProvider(rawProv);
      if (!configuredByProvider.has(prov)) continue;
      const concrete = (Array.isArray(group.models) ? group.models : [])
        .filter((row) => row?.status === 'ready' && isConcreteDropModelRef(row.ref, row))
        .map((row) => ({
          ref: row.ref,
          label: row.label || row.ref.slice(row.ref.indexOf('/') + 1),
          status: 'ready',
          automatic: false,
        }));
      if (concrete.length > 0) {
        hostedGroupsByProvider.set(prov, {
          provider: prov,
          name: group.name || Providers?.displayName?.(prov) || prov,
          runs: 'online',
          models: concrete,
        });
      }
    }
    for (const [prov, items] of configuredByProvider.entries()) {
      if (hostedGroupsByProvider.has(prov)) continue;
      const fallbackRows = items
        .filter((item) => item?.model)
        .map((item) => ({
          ref: `${prov}/${item.model}`,
          label: item.label || item.model,
          status: 'ready',
          automatic: false,
        }));
      if (fallbackRows.length > 0) {
        hostedGroupsByProvider.set(prov, {
          provider: prov,
          name: Providers?.displayName?.(prov) || prov,
          runs: 'online',
          models: fallbackRows,
        });
      }
    }
    const hostedProviders = Array.from(hostedGroupsByProvider.values())
      .sort((a, b) => (Providers?.orderIndex?.(a.provider) ?? 99) - (Providers?.orderIndex?.(b.provider) ?? 99));
    const hasAiModels = hostedProviders.some((group) => group.models.length > 0);
    const hostedListing = {
      function: 'drop_lease',
      catalogue_loading: false,
      providers: hostedProviders,
    };
    const activeChoice = typeof conversationChoice === 'function' ? conversationChoice() : null;
    const pickInitialAiChoice = () => {
      if (!hasAiModels) return null;
      const allRefs = hostedProviders.flatMap((g) => g.models.map((m) => m.ref));
      const activeRef = activeChoice?.model || '';
      if (activeRef && allRefs.includes(activeRef)) return { model: activeRef };
      if (activeRef.includes('/')) {
        const activeProv = canonicalDropProvider(activeRef.slice(0, activeRef.indexOf('/')));
        const matchGroup = hostedProviders.find((g) => canonicalDropProvider(g.provider) === activeProv);
        if (matchGroup?.models[0]?.ref) return { model: matchGroup.models[0].ref };
      }
      return allRefs[0] ? { model: allRefs[0] } : null;
    };
    let selectedAiChoice = pickInitialAiChoice();
    const aiToggle = Signal.switchControl({
      document,
      label: t('drop.aiLeaseToggle'),
      labelClassName: 'caption visually-hidden',
      checked: false,
      disabled: !hasAiModels,
      attributes: { id: 'drop-ai-enabled' },
    });
    const aiModelPicker = Signal.modelPicker({
      document,
      function: 'drop_lease',
      listing: hostedListing,
      choice: selectedAiChoice,
      layout: 'settings',
      idPrefix: 'drop-ai',
      labels: typeof modelPickerLabels === 'function' ? modelPickerLabels() : {},
      disabled: !hasAiModels,
    }, {
      choose: (choice) => {
        if (choice && choice.model) selectedAiChoice = { model: choice.model };
      },
      fix: (row) => {
        if (row?.status === 'needs_key') headerHooks.settingsPage?.('api');
      },
    });
    const aiTurnsInput = Signal.field({
      document,
      label: t('drop.aiTurnsLabel'),
      type: 'number',
      value: '10',
      attributes: { id: 'drop-ai-max-turns', min: '1', max: '1000' },
    });
    // Codex/Issue #2083, #2085: conditional sections and multi-field dialog forms use
    // Signal.dialogBody({ rhythm: 'sections' }) and canonical Signal.modelPicker so
    // inter-section spacing stays aligned and leased AI matches Papyrus model selection.
    const aiConfigWrap = Signal.dialogBody({
      document,
      rhythm: 'sections',
      attributes: { id: 'drop-ai-config' },
      content: [
        aiModelPicker.element,
        Signal.fieldGroup({ document, label: t('drop.aiTurnsLabel'), labelFor: 'drop-ai-max-turns', control: aiTurnsInput }),
        Signal.card({
          document,
          framed: false,
          title: t('drop.aiRelayTitle'),
          supporting: t('drop.aiRelayNotice'),
          attributes: { role: 'note' },
        }),
      ],
    });
    aiConfigWrap.hidden = true;

    const progressHost = Signal.node('div', { document, attributes: { id: 'drop-create-progress' } });
    progressHost.hidden = true;
    const handoffHost = Signal.dialogBody({
      document,
      rhythm: 'sections',
      attributes: { id: 'drop-handoff-panel' },
    });
    handoffHost.hidden = true;

    const titlebar = Signal.dialogTitlebar({
      document,
      title: t('drop.dialogTitle', { title: docTitle }),
      titleId: 'drop-send-title',
      caption: t('drop.dialogCaption'),
      onClose: close,
      closeLabel: t('action.close'),
    });
    const setFeedback = (kind, message) => {
      Signal.dialogTitlebar.configure(titlebar, {
        feedback: message ? { kind: kind || 'info', text: message } : null,
      });
    };
    const dropErrorMessage = (errorOrCode) => {
      const problem = errorOrCode && typeof errorOrCode === 'object' ? errorOrCode.problem : null;
      const code = typeof errorOrCode === 'string'
        ? errorOrCode
        : (problem?.error || errorOrCode?.code || '');
      const translated = {
        vault_not_open: t('drop.vaultNotOpen'),
        unauthorized: t('drop.vaultUnauthorized'),
        not_connected: t('drop.vaultUnauthorized'),
        vault_required: t('drop.storeNotConnected'),
        vault_missing: t('drop.storeNotConnected'),
        vault_full: t('settings.vaultFull'),
        ai_lease_unavailable: t('drop.aiLeaseUnavailable'),
        missing_sender_name: t('drop.missingSenderName'),
      }[code];
      if (translated) return translated;
      if (errorOrCode && typeof errorOrCode === 'object' && typeof errorOrCode.message === 'string' && errorOrCode.message.trim()) {
        return errorOrCode.message;
      }
      return t('drop.storeNotConnected');
    };

    const createBtn = Signal.button({
      document,
      text: t('drop.createButton'),
      variant: 'primary',
      disabled: !dropStoreConnected || !hasSenderName,
      attributes: { id: 'drop-create-submit' },
    });
    const cancelBtn = Signal.button({ document, text: t('action.cancel'), variant: 'quiet', onClick: close });

    if (!dropStoreConnected) {
      setFeedback('error', dropErrorMessage(dropStoreError || 'vault_required'));
    } else if (!hasSenderName) {
      setFeedback('error', t('drop.missingSenderName'));
    }

    const inputEl = (node) => (node?.matches?.('input, select, textarea') ? node : node?.querySelector?.('input, select, textarea'));
    const aiToggleEl = inputEl(aiToggle);
    aiToggleEl?.addEventListener('change', () => {
      aiConfigWrap.hidden = !aiToggleEl.checked;
    });

    const aiLeaseRow = Signal.list({
      document,
      embedded: true,
      items: [
        Signal.listItem({
          document,
          id: 'drop-ai-lease-row',
          tile: Signal.listTile({
            document,
            title: t('drop.aiLeaseToggle'),
            detail: hasAiModels ? t('drop.aiLeaseSupporting') : t('drop.aiNoModels'),
            control: aiToggle,
            setting: true,
          }),
        }),
      ],
    });

    const formWrap = Signal.dialogBody({
      document,
      rhythm: 'sections',
      attributes: { id: 'drop-create-form' },
      content: [
        Signal.fieldGroup({
          document,
          label: t('drop.recipientLabel'),
          labelFor: 'drop-recipient-label',
          control: recipientInput,
          supporting: t('drop.recipientSupporting'),
        }),
        Signal.fieldGroup({ document, label: t('drop.editModeLabel'), labelFor: 'drop-edit-mode', control: modeSelect }),
        Signal.fieldGroup({ document, label: t('drop.expiryLabel'), labelFor: 'drop-expiry-days', control: expirySelect }),
        aiLeaseRow,
        aiConfigWrap,
      ],
    });

    let dialog = null;
    createBtn.addEventListener('click', async () => {
      if (!hasSenderName) {
        setFeedback('error', t('drop.missingSenderName'));
        return;
      }
      const label = (inputEl(recipientInput)?.value || '').trim();
      if (!label) {
        setFeedback('error', t('drop.recipientSupporting'));
        inputEl(recipientInput)?.focus();
        return;
      }
      setFeedback(null, '');
      createBtn.disabled = true;
      cancelBtn.disabled = true;
      progressHost.replaceChildren(Signal.progress({ document, label: t('drop.creatingProgress') }));
      progressHost.hidden = false;
      try {
        const aiEnabled = Boolean(aiToggleEl?.checked);
        const selectedRef = String(selectedAiChoice?.model || '');
        const slashIdx = selectedRef.indexOf('/');
        const chosenProvider = slashIdx > 0 ? canonicalDropProvider(selectedRef.slice(0, slashIdx)) : '';
        const chosenBareModel = slashIdx > 0 ? selectedRef.slice(slashIdx + 1) : '';
        const maxTurns = Math.max(1, Math.min(1000, Number(inputEl(aiTurnsInput)?.value || 10) || 10));
        const payload = {
          recipient_label: label,
          edit_mode: inputEl(modeSelect)?.value || 'fill_open_parts',
          expiry_days: Number(inputEl(expirySelect)?.value || 14) || 14,
          ai: aiEnabled && chosenProvider && chosenBareModel
            ? {
              enabled: true,
              model_id: `${chosenProvider}/${chosenBareModel}`,
              provider: chosenProvider,
              model: chosenBareModel,
              max_turns: maxTurns,
            }
            : { enabled: false, max_turns: 0 },
        };
        const created = await api('/documents/' + encodeURIComponent(docId) + '/drops', {
          method: 'POST',
          body: JSON.stringify(payload),
        });
        progressHost.hidden = true;
        formWrap.hidden = true;
        const dropId = created.drop?.drop_id || '';
        const linkValue = Signal.field({
          document,
          label: t('drop.linkLabel'),
          value: created.drop_url || '',
          readOnly: true,
          attributes: { id: 'drop-handoff-url', readonly: 'readonly' },
        });
        const codeValue = Signal.field({
          document,
          label: t('drop.codeLabel'),
          value: created.unlock_code || '',
          readOnly: true,
          attributes: { id: 'drop-handoff-code', readonly: 'readonly' },
        });
        const draft1Btn = Signal.button({
          document,
          text: t('drop.draftEmailLink'),
          variant: 'primary',
          attributes: { id: 'drop-draft-email-1' },
          onClick: async () => {
            await api('/drops/' + encodeURIComponent(dropId) + '/email-draft', {
              method: 'POST',
              body: JSON.stringify(created.email_link_draft),
            });
            setFeedback('success', t('drop.draftOpened'));
          },
        });
        const draft2Btn = Signal.button({
          document,
          text: t('drop.draftEmailCode'),
          variant: 'secondary',
          attributes: { id: 'drop-draft-email-2' },
          onClick: async () => {
            await api('/drops/' + encodeURIComponent(dropId) + '/email-draft', {
              method: 'POST',
              body: JSON.stringify(created.email_code_draft),
            });
            setFeedback('success', t('drop.draftOpened'));
          },
        });
        const copyLinkBtn = Signal.button({
          document,
          text: t('drop.copyLink'),
          variant: 'quiet',
          attributes: { id: 'drop-copy-link' },
          onClick: async () => {
            await navigator.clipboard?.writeText?.(created.drop_url || '');
            setFeedback('success', t('drop.copied'));
          },
        });
        const copyCodeBtn = Signal.button({
          document,
          text: t('drop.copyCode'),
          variant: 'quiet',
          attributes: { id: 'drop-copy-code' },
          onClick: async () => {
            await navigator.clipboard?.writeText?.(created.unlock_code || '');
            setFeedback('success', t('drop.copied'));
          },
        });
        handoffHost.replaceChildren(
          Signal.card({
            document,
            framed: false,
            title: t('drop.handoffTitle'),
            supporting: t('drop.handoffSupporting'),
          }),
          Signal.dialogBody({
            document,
            content: [
              Signal.fieldGroup({ document, label: t('drop.linkLabel'), labelFor: 'drop-handoff-url', control: linkValue }),
              Signal.actionGroup({ document, actions: [draft1Btn, copyLinkBtn] }),
            ],
          }),
          Signal.dialogBody({
            document,
            content: [
              Signal.fieldGroup({ document, label: t('drop.codeLabel'), labelFor: 'drop-handoff-code', control: codeValue }),
              Signal.actionGroup({ document, actions: [draft2Btn, copyCodeBtn] }),
            ],
          }),
        );
        handoffHost.hidden = false;
        createBtn.hidden = true;
        cancelBtn.disabled = false;
        cancelBtn.textContent = t('action.close');
        await Promise.all([
          refreshPeers().catch(() => {}),
          refreshList().catch(() => {}),
          current && current.id === docId && typeof refreshDocumentVersion === 'function'
            ? refreshDocumentVersion().catch(() => {})
            : Promise.resolve(),
        ]);
      } catch (error) {
        progressHost.hidden = true;
        createBtn.disabled = false;
        cancelBtn.disabled = false;
        setFeedback('error', dropErrorMessage(error));
      }
    });

    dialog = Signal.dialogShell({
      document,
      id: 'drop-send-dialog',
      titleId: 'drop-send-title',
      titlebar,
      body: [progressHost, formWrap, handoffHost],
      actions: Signal.actionGroup({ document, actions: [cancelBtn, createBtn] }),
    });
    dialog.addEventListener('close', () => {
      aiModelPicker.destroy?.();
      dialog.remove();
    });
    document.body.append(dialog);
    enhanceSelect(inputEl(modeSelect));
    enhanceSelect(inputEl(expirySelect));
    dialog.showModal();
    inputEl(recipientInput)?.focus();
  }
  function peerArtifactTitle(file, bytes) {
    try {
      const text = new TextDecoder().decode(bytes);
      const title = new DOMParser().parseFromString(text, 'text/html').querySelector('title')?.textContent.trim();
      if (title) return title;
    } catch (_) { /* deterministic filename fallback */ }
    return String(file?.name || '').replace(/\.html?$/i, '') || t('verify.document');
  }
  function rememberAuthorCopy() {
    return {
      eyebrow: t('people.eyebrow'), title: t('verify.rememberedAuthor'),
      fromDocument: t('peer.fromDocument'), verifiedAuthor: t('verify.verifiedAuthor'),
      verified: t('verify.verified'), document: t('verify.document'),
      fingerprint: t('verify.signingKey'), introduction: t('verify.provenance'),
      introductionMatches: t('verify.provenanceRemembered'),
      name: t('verify.remember'), nameSupporting: t('verify.rememberCaption'),
      remember: t('verify.rememberedAuthor'),
    };
  }
  function clearPendingPeerArtifact() {
    pendingPeerArtifact = null;
    rememberAuthorFeedback = null;
  }
  function returnFromRememberAuthor(section, message = null) {
    const returnToPeople = pendingPeerArtifact?.returnToPeople;
    clearPendingPeerArtifact();
    if (returnToPeople) openPeopleDialog();
    else renderPeersDialog({ open: true, selected: section || 'shared' });
    if (message) peerStatus(message, 'success');
  }
  function renderRememberAuthor({ forceOpen = false, busy = false } = {}) {
    const previous = rememberAuthorDialog;
    const reopen = forceOpen || Boolean(previous.open);
    const artifact = pendingPeerArtifact;
    let dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'remember-author-dialog',
      state: 'Name author',
      mode: 'application',
      model: {
        className: 'dialog--naming', titleId: 'remember-author-title', closeLabel: t('action.close'),
        fileName: artifact?.file?.name || '', documentTitle: artifact?.title || '',
        fingerprint: artifact?.verification?.author || '',
        authorName: artifact?.verification?.author_label || '',
        introduction: artifact ? t('verify.provenanceRemembered') : '',
        label: artifact?.label || '', fieldId: 'remember-author-name', busy,
        feedback: rememberAuthorFeedback, copy: rememberAuthorCopy(),
      },
      actions: {
        'local-name': ({ value }) => { if (pendingPeerArtifact) pendingPeerArtifact.label = value || ''; },
        remember: rememberVerifiedAuthor,
        close: () => {
          if (!rememberAuthorDismissReturns) return;
          const section = pendingPeerArtifact?.returnSection || 'shared';
          returnFromRememberAuthor(section);
        },
      },
    });
    rememberAuthorDialog = dialog;
    if (reopen && !rememberAuthorDialog.open) rememberAuthorDialog.showModal();
    return dialog;
  }
  async function rememberVerifiedAuthor() {
    if (!pendingPeerArtifact) return;
    const label = String(pendingPeerArtifact.label || '').trim();
    if (!label) {
      rememberAuthorFeedback = { text: t('peer.enterName'), kind: 'error' };
      renderRememberAuthor();
      return;
    }
    const artifact = pendingPeerArtifact;
    rememberAuthorFeedback = { text: t('peer.verifyingIndependently'), kind: 'live' };
    renderRememberAuthor({ busy: true });
    try {
      const author = await apiRaw('/authors/remember?label=' + encodeURIComponent(label), artifact.bytes);
      const section = artifact.returnSection;
      rememberAuthorDismissReturns = false;
      clearPendingPeerArtifact();
      rememberAuthorDialog.close();
      renderPeersDialog({ open: true, selected: section });
      peerStatus(t('peer.saved', { label: author.label, identity: shortIdentity(author.fingerprint) }), 'success');
      await refreshPeers();
    } catch (error) {
      rememberAuthorFeedback = { text: error.message, kind: 'error' };
      renderRememberAuthor();
    } finally {
      rememberAuthorDismissReturns = true;
    }
  }
  async function handleRememberAuthorFile(file, returnToPeople = false) {
    if (!file) return;
    clearPendingPeerArtifact();
    peerStatus(t('peer.checkingIntroduce'), 'live');
    try {
      const bytes = await file.arrayBuffer();
      const verification = await apiRaw('/verify', bytes);
      if (verification.verdict !== 'verified') {
        peerStatus(t('peer.notValidIntroduction'), 'error');
        return;
      }
      const introduction = verification.peer;
      if (!introduction) {
        peerStatus(t('peer.noPeerInfo'), 'error');
        return;
      }
      if (introduction.version !== 1
          || introduction.protocol !== 'papyrus/artifact/1'
          || introduction.endpoint !== verification.author) {
        peerStatus(t('peer.unusablePeerInfo'), 'error');
        return;
      }
      pendingPeerArtifact = {
        file, bytes, verification, label: '', returnSection: sharingSelectedSection, returnToPeople,
        title: peerArtifactTitle(file, bytes),
      };
      rememberAuthorFeedback = null;
      rememberAuthorDismissReturns = true;
      peerStatus();
      // REQ-PAP-399: Remember author opens over the Sharing workspace.
      renderRememberAuthor({ forceOpen: true });
      rememberAuthorDialog.querySelector('[data-author-name-input]')?.focus();
    } catch (error) {
      peerStatus(error.message, 'error');
    }
  }
  function chooseRememberAuthorDocument() {
    const chooser = document.createElement('input');
    chooser.type = 'file';
    chooser.accept = 'text/html,.html,.htm';
    chooser.onchange = () => handleRememberAuthorFile(chooser.files?.[0], true);
    chooser.click();
  }
  renderRememberAuthor();
  async function publishCurrentDocument() {
    if (!current) { peerStatus(t('share.openFirst'), 'error'); return; }
    peerStatus(t('share.freezingSigning', { title: current.title }), 'live');
    try {
      const published = await api('/documents/' + current.id + '/publish', { method: 'POST', body: JSON.stringify({}) });
      await refreshDocumentVersion();
      await refreshExportState();
      await refreshPeers();
      peerStatus(t('share.publishedReady', { version: publicationVersion(published) }), 'success');
      reportExport(published);
    } catch (error) { peerStatus(error.message, 'error'); }
  }

  const { enhanceSelect } = PapyrusSelect;
  // DET-PAP-268: the header pickers are re-populated and re-enhanced on every
  // header render — fresh native mounts each time, same canonical enhancement.
  addHeaderEnhancer(header => {
    const design = header.querySelector('#design');
    if (design && !design._cselect) enhanceSelect(design, { underline: true, placeholder: t('picker.design') });
    const language = header.querySelector('#language');
    if (language && !language.hidden) {
      browserI18n.bindLanguagePicker(language);
      enhanceSelect(language, { underline: true, align: 'right' });
    }
  });
  loadSharingActivities().catch(() => {});
  // The language picker (issue #136): same themed listbox as the model picker,
  // top-right so its menu opens leftward, each row a flag beside its endonym.

  // Document controls need a document open; the dialog does not — you can
  // start a document by talking to it (SREQ-PAP-009).
