// Papyrus — pure localized source-access presentation projection.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusSourceAccess = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Situation-specific path/range/search/argument/I/O details intentionally
  // remain absent and fall back to their stored English (REQ-PAP-109).
  const REFUSAL_KEYS = {
    source_not_attached: 'sources.refusal.notAttached',
    document_not_found: 'sources.refusal.documentGone',
    invalid_document: 'sources.refusal.documentGone',
    consent_required: 'sources.refusal.consentRequired',
    consent_not_pending: 'sources.refusal.consentExpired',
    symlink_declined: 'sources.refusal.linkDeclined',
    symlink_unanswered: 'sources.refusal.linkUnanswered',
    revoked_mid_read: 'sources.refusal.revoked',
    folder_selection_not_pending: 'sources.refusal.selectionExpired',
    download_destination_not_pending: 'sources.refusal.destinationExpired',
    export_offer_not_pending: 'sources.refusal.offerExpired',
    corrupt: 'sources.refusal.corrupt',
    picker: 'sources.refusal.picker',
    reference_missing: 'sources.refusal.referenceMissing',
    reference_archived: 'sources.refusal.referenceArchived',
    reference_unreadable: 'sources.refusal.referenceUnreadable',
    reference_self: 'sources.refusal.referenceSelf',
    library_folder_missing: 'sources.refusal.libraryFolderMissing',
  };

  function refusalWording(code, storedText, translate) {
    const key = code && REFUSAL_KEYS[code];
    if (!key) return storedText;
    const wording = translate(key);
    return wording === key ? storedText : wording;
  }

  function project(access, translate) {
    const success = access.status === 'success';
    const search = access.search;
    const across = search && Number.isFinite(search.sources);
    const parts = [];
    if (search) {
      parts.push(translate('sources.searchFor', {
        scope: translate('sources.searchScope.' + search.scope),
        mode: translate('sources.searchMode.' + search.mode),
        pattern: search.pattern,
      }));
      if (across) parts.push(translate('sources.searchSources', { count: search.sources }));
      if (success) {
        parts.push(translate('sources.searchMatches', { count: search.matches }));
        if (search.matches > 0) {
          parts.push(translate('sources.searchFiles', { count: search.files }));
        }
        if (Number.isFinite(search.examined)) {
          parts.push(translate('sources.searchExamined', { count: search.examined }));
        }
        if (search.stopped) parts.push(translate('sources.searchStopped.' + search.stopped));
      }
    } else {
      parts.push(access.actual || access.requested);
    }
    parts.push(refusalWording(access.detail_code, access.detail, translate));
    const operation = {
      file_read: 'sources.fileRead',
      line_count: 'sources.linesCounted',
      search_files: 'sources.searched',
      list_directory: 'sources.folderListed',
      reference_outline: 'sources.outlineRead',
      reference_element: 'sources.elementRead',
    };
    return {
      className: 'source-access' + (success ? '' : ' refused'),
      label: translate(operation[access.operation] || 'sources.sourceAccessed'),
      badgeClass: 'badge badge--' + (success ? 'info' : 'caution'),
      badgeText: translate(success ? 'sources.accessed' : 'sources.refused'),
      path: access.path || (across ? translate('sources.searchEverything') : ''),
      detail: parts.filter(Boolean).join(' · '),
    };
  }

  // REQ-PAP-088 / DET-PAP-058 (issue #1195): every model reads attached text
  // files and folders through Papyrus's own reading tools; a model's declared
  // types say only what it opens natively. An attached managed file is
  // unopenable when its type is known, not textual, and not declared.
  const TEXTUAL_TYPES = new Set([
    'application/json', 'application/xml', 'application/javascript',
    'application/x-yaml', 'application/yaml', 'image/svg+xml',
  ]);

  function textual(mime) {
    return mime.startsWith('text/') || TEXTUAL_TYPES.has(mime)
      || mime.endsWith('+json') || mime.endsWith('+xml');
  }

  function unopenableSources(sources, model) {
    const declared = new Set(model && model.file_upload && Array.isArray(model.file_upload.mime_types)
      ? model.file_upload.mime_types : []);
    return (sources || []).filter(source => {
      if (source.kind !== 'file' && source.kind !== 'image') return false;
      const mime = typeof source.mime_type === 'string' ? source.mime_type.toLowerCase() : '';
      return !!mime && !textual(mime) && !declared.has(mime);
    });
  }

  return { REFUSAL_KEYS, refusalWording, project, unopenableSources };
});
