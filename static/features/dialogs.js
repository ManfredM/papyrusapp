  // REQ-PAP-229 / DET-PAP-203: approved Dialogs are native application
  // projections of their newest catalogue composition, never adopted legacy
  // content. Domain features attach behavior through the stable ids below.
  function replaceApprovedDialog(id, state, model, wire) {
    const previous = el(id);
    let dialog = window.PapyrusDialogControllers.mount(id, {
      Signal,
      document,
      id,
      state,
      mode: 'application',
      // Issue #1140: the catalogue inventory owns each approved Dialog's width.
      model,
      actions: {},
      deferActions: true,
    });
    if (wire) wire(dialog);
    dialog = window.PapyrusDialogControllers.replace(previous, dialog);
    return dialog;
  }

  {
    const previous = el('confirm-overlay');
    let dialog = window.PapyrusDialogControllers.mount('confirm-overlay', {
      Signal,
      document,
      mode: 'application',
      model: {
        className: 'dialog--narrow',
    titleId: 'confirm-title',
        cardId: 'confirm-box',
        messageId: 'confirm-message',
        cancelId: 'confirm-cancel',
        confirmId: 'confirm-ok',
    closeLabel: t('action.cancel'),
    title: t('action.delete'),
    message: t('confirm.noKeep'),
    confirmLabel: t('confirm.yesDelete'),
    cancelLabel: t('confirm.noKeep'),
        confirmVariant: 'danger-primary',
      },
      actions: {},
      deferActions: true,
    });
    dialog = window.PapyrusDialogControllers.replace(previous, dialog);
  }

  replaceApprovedDialog('source-consent-dialog', 'Review access', {
    titleId: 'source-consent-title', closeLabel: t('action.close'),
    fieldIds: { link: 'source-consent-link', target: 'source-consent-target', scope: 'source-consent-scope' },
    actionIds: { deny: 'source-consent-deny', once: 'source-consent-once', always: 'source-consent-always' },
    copy: {
      eyebrow: t('consent.eyebrow'), title: t('consent.dialogTitle'), cardTitle: t('consent.cardTitle'),
      badge: t('consent.cardBadge'), supporting: t('consent.cardSupporting'), linkLabel: t('consent.link'),
      targetLabel: t('consent.target'), scopeLabel: t('consent.scopeLabel'), durationTitle: t('consent.durationTitle'),
      durationSupporting: t('consent.durationSupporting'), deny: t('consent.deny'), once: t('consent.once'), always: t('consent.always'),
    },
  });

  replaceApprovedDialog('file-upload-consent-dialog', 'Review upload', {
    titleId: 'file-upload-consent-title', closeLabel: t('action.close'), purpose: t('upload.purposeAnswer'),
    fieldIds: { file: 'file-upload-consent-path', size: 'file-upload-consent-type', provider: 'file-upload-consent-destination', purpose: 'file-upload-consent-purpose' },
    actionIds: { deny: 'file-upload-consent-deny', file: 'file-upload-consent-file', turn: 'file-upload-consent-turn', chat: 'file-upload-consent-chat' },
    copy: {
      eyebrow: t('upload.eyebrow'), cardTitle: t('upload.cardTitle'), badge: t('upload.cardBadge'),
      fileLabel: t('upload.file'), sizeLabel: t('upload.sizeLabel'), providerLabel: t('upload.providerLabel'),
      purposeLabel: t('upload.purposeLabel'), boundaryTitle: t('upload.boundaryTitle'),
      boundarySupporting: t('upload.boundarySupporting'), deny: t('upload.deny'), fileAction: t('upload.thisFile'),
      turn: t('upload.thisTurn'), chat: t('upload.thisChat'),
    },
  });
