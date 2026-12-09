// GENERATED from design-system/chat-questions.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Papyrus clarifying-question presentation (REQ-PAP-459 / DET-PAP-482,
// issue #2186). Pure projections over server question payloads and persisted
// ChatTurn.questions exchanges, plus Signal compositions for the docked
// stepped prompt and the settled chat-history summary card.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusChatQuestions = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  const ENGLISH = Object.freeze({
    'chat.questions.regionLabel': 'Clarifying questions',
    'chat.questions.stepProgress': 'Question {current} of {total}',
    'chat.questions.multiHint': 'Select one or more',
    'chat.questions.recommended': 'Recommended',
    'chat.questions.other': 'Other',
    'chat.questions.otherPlaceholder': 'Type your own answer…',
    'chat.questions.back': 'Back',
    'chat.questions.next': 'Next',
    'chat.questions.submitOne': 'Send answer',
    'chat.questions.submitMany': 'Send answers',
    'chat.questions.skip': 'Skip',
    'chat.questions.skipAll': 'Skip all',
    'chat.questions.submitting': 'Sending…',
    'chat.questions.waiting': 'Waiting for your answer…',
    'chat.questions.continuing': 'Continuing with your answer…',
    'chat.questions.summaryTitle': 'Questions answered',
    'chat.questions.status.answered': 'Answered',
    'chat.questions.status.skipped': 'Skipped',
    'chat.questions.status.cancelled': 'Cancelled',
    'chat.questions.skippedDetail': 'Skipped — let Papyrus decide',
    'chat.questions.submitFailed': 'Could not send your answer.',
  });

  function english(key, params = null) {
    let value = String(ENGLISH[key] || key);
    if (params) {
      for (const [name, replacement] of Object.entries(params)) {
        value = value.replaceAll(`{${name}}`, String(replacement));
      }
    }
    return value;
  }

  function signal(options) {
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    return Signal;
  }

  function promptLabels(t) {
    return {
      regionLabel: t('chat.questions.regionLabel'),
      stepProgress: (params) => t('chat.questions.stepProgress', params),
      multiHint: t('chat.questions.multiHint'),
      recommended: t('chat.questions.recommended'),
      other: t('chat.questions.other'),
      otherPlaceholder: t('chat.questions.otherPlaceholder'),
      back: t('chat.questions.back'),
      next: t('chat.questions.next'),
      submitOne: t('chat.questions.submitOne'),
      submitMany: t('chat.questions.submitMany'),
      skip: t('chat.questions.skip'),
      skipAll: t('chat.questions.skipAll'),
      submitting: t('chat.questions.submitting'),
    };
  }

  function projectPrompt(event, options = {}) {
    const t = typeof options.t === 'function' ? options.t : english;
    const raw = event && Array.isArray(event.questions) ? event.questions : [];
    const questions = raw.map((q, index) => ({
      id: typeof q?.id === 'string' && q.id.trim() ? q.id.trim() : `q${index + 1}`,
      header: typeof q?.header === 'string' && q.header.trim() ? q.header.trim() : '',
      question: typeof q?.question === 'string' ? q.question.trim() : '',
      multi_select: Boolean(q?.multi_select),
      options: Array.isArray(q?.options)
        ? q.options.map((opt) => ({
            label: typeof opt?.label === 'string' ? opt.label.trim() : '',
            description: typeof opt?.description === 'string' && opt.description.trim() ? opt.description.trim() : '',
            recommended: Boolean(opt?.recommended),
          }))
        : [],
    }));
    return {
      requestId: event && typeof event.request_id === 'string' ? event.request_id : '',
      questions,
      labels: promptLabels(t),
    };
  }

  function formatAnswerDetail(item, t) {
    if (!item || item.skipped) return t('chat.questions.skippedDetail');
    const parts = Array.isArray(item.selected)
      ? item.selected.map((v) => String(v || '').trim()).filter(Boolean)
      : [];
    const other = typeof item.other === 'string' ? item.other.trim() : '';
    if (other) parts.push(`${t('chat.questions.other')}: ${other}`);
    return parts.length ? parts.join(' · ') : t('chat.questions.skippedDetail');
  }

  function projectSummary(exchange, options = {}) {
    const t = typeof options.t === 'function' ? options.t : english;
    const outcome = exchange && ['answered', 'skipped', 'cancelled'].includes(exchange.outcome)
      ? exchange.outcome
      : 'answered';
    const raw = exchange && Array.isArray(exchange.questions) ? exchange.questions : [];
    const items = raw.map((entry, index) => {
      const skipped = Boolean(entry && entry.skipped);
      const title = entry && typeof entry.header === 'string' && entry.header.trim()
        ? `${entry.header.trim()}: ${String(entry.question || '').trim()}`
        : String((entry && entry.question) || `Question ${index + 1}`).trim();
      return {
        id: (entry && entry.id) || `q${index + 1}`,
        title,
        detail: formatAnswerDetail(entry, t),
        skipped,
        symbol: skipped ? 'skip_next' : 'check_circle',
      };
    });
    return {
      title: t('chat.questions.summaryTitle'),
      outcome,
      outcomeLabel: t(`chat.questions.status.${outcome}`),
      outcomeVariant: outcome === 'answered' ? 'success' : 'outline',
      items,
    };
  }

  function renderPrompt(model, options = {}) {
    const document = options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    return Signal.questionPrompt({
      document,
      questions: model.questions,
      labels: model.labels || promptLabels(t),
      initialDraft: options.initialDraft || null,
      onDraftChange: options.onDraftChange,
      onSubmit: options.onSubmit,
      onSkipAll: options.onSkipAll,
      attributes: options.attributes,
    });
  }

  function renderSummary(model, options = {}) {
    const document = options.document || root.document;
    const Signal = signal(options);
    const header = document.createElement('div');
    header.className = 'question-summary__header';
    const title = document.createElement('strong');
    title.textContent = model.title;
    header.appendChild(title);
    header.appendChild(Signal.badge({
      document,
      text: model.outcomeLabel,
      variant: model.outcomeVariant,
      attributes: { 'data-question-outcome': model.outcome },
    }));

    const items = model.items.map((item) => Signal.listItem({
      document,
      leading: Signal.materialIcon({ document, symbol: item.symbol, size: 20 }),
      tile: Signal.listTile({
        document,
        title: item.title,
        detail: item.detail,
      }),
      attributes: { 'data-question-answer-state': item.skipped ? 'skipped' : 'answered' },
    }));
    const list = Signal.list({
      document,
      embedded: true,
      items,
      attributes: { 'data-question-summary-list': '' },
    });

    const element = document.createElement('div');
    element.className = 'msg assistant question-summary';
    element.setAttribute('data-question-summary', '');
    element.appendChild(header);
    element.appendChild(list);
    return element;
  }

  return {
    ENGLISH,
    projectPrompt,
    projectSummary,
    renderPrompt,
    renderSummary,
  };
});
