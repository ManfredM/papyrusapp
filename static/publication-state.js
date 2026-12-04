// Papyrus — pure publication and maintained-export presentation projections.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusPublicationState = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function publicationVersion(publication) {
    return Number.isInteger(publication && publication.version)
      ? publication.version
      : publication && publication.index;
  }

  function hasPublishableContent(body) {
    if (String(body || '').includes('<script type="application/papyrus-ledger+json" data-papyrus-proof>')) {
      return false;
    }
    const content = String(body || '')
      .replace(/<(?:style|script)\b[^>]*>[\s\S]*?<\/(?:style|script)>/gi, '');
    if (/<(?:img|svg|canvas|video|audio|table|hr)\b/i.test(content)) return true;
    return content.replace(/<[^>]*>/g, '').replace(/&(?:nbsp|#160|#xA0);/gi, ' ').trim().length > 0;
  }

  function documentVersionState({ document, publication, body } = {}) {
    if (!document) return { kind: 'hidden', actionable: false };
    const version = publicationVersion(publication);
    if (publication && publication.status !== 'unrecorded' && Number.isInteger(version)) {
      if (publication.status === 'verified') return { kind: 'published', version, actionable: false };
      if (publication.status === 'mismatch') return { kind: 'modified', version, actionable: true };
      return { kind: 'invalid', version, actionable: false };
    }
    if (!document.immutable && hasPublishableContent(body)) {
      return { kind: 'initial', version: 0, actionable: true };
    }
    return { kind: 'hidden', actionable: false };
  }

  function headerVersionControls(state, translate) {
    if (!state || state.kind === 'hidden') {
      return { versionBadge: null, createVersion: { visible: false } };
    }
    const version = state.version;
    const hasEntries = Boolean(state.entries);
    const badges = {
      initial: { text: translate('version.initial'), variant: 'outline' },
      published: { text: translate('verify.version', { version }), variant: 'success' },
      modified: { text: translate('verify.modifiedFrom', { version }), variant: 'caution' },
      invalid: { text: translate('verify.versionIssue', { version }), variant: 'error' },
      received: {
        text: hasEntries
          ? (version == null ? translate('docactions.receivedWithEntries') : translate('docactions.receivedVersionWithEntries', { version }))
          : (version == null ? translate('docactions.immutableReceived') : translate('docactions.immutableReceivedVersion', { version })),
        variant: 'info',
      },
    };
    const versionBadge = badges[state.kind] || null;
    const createVersion = state.actionable
      ? {
          visible: true,
          label: state.kind === 'initial'
            ? translate('version.openInitial')
            : translate('version.open', { version }),
        }
      : { visible: false };
    return { versionBadge, createVersion };
  }

  function folderName(directory) {
    const parts = String(directory || '').split('/').filter(Boolean);
    return parts.length ? parts[parts.length - 1] : String(directory || '');
  }

  function exportFailureText(reason, file, translate) {
    if (reason === 'foreign_file') return translate('export.foreignFile', { file: file || '' });
    if (reason === 'folder_unavailable') return translate('export.unavailableFolder');
    return translate('export.writeFailed');
  }

  function exportOutcome(result, translate) {
    const outcome = result && result.export;
    if (!outcome || outcome.state === 'none') return null;
    if (outcome.state === 'updated' || outcome.state === 'created') {
      return { text: translate('export.updated', { file: outcome.file, version: outcome.version }) };
    }
    return { text: exportFailureText(outcome.reason, outcome.file, translate), isError: true };
  }

  return {
    publicationVersion, hasPublishableContent, documentVersionState, headerVersionControls,
    folderName, exportFailureText, exportOutcome,
  };
});
