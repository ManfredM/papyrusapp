// GENERATED from design-system/delivery-plan.js — DO NOT EDIT. Regenerate: scripts/sync-design-system.sh
// Papyrus delivery plan entry (REQ-PAP-423 / DET-PAP-428 / UT-PAP-1053,
// issue #1702). A turn that plans its work shows one entry in the
// conversation: every step with its state, the live progress while it runs,
// and a summary afterwards. `project` is pure over the plan the server sends
// (`plan` events and the stored turn's `plan`); `render` and `update` compose
// Signal List, List item, Badge, Material Symbol and Progress, so the design
// fixture and the application share one anatomy.
(function (root, factory) {
  const api = factory(root);
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusDeliveryPlan = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function (root) {
  'use strict';

  const SYMBOLS = Object.freeze({
    pending: 'radio_button_unchecked',
    working: 'progress_activity',
    done: 'check_circle',
    failed: 'error',
    skipped: 'skip_next',
  });

  const ENGLISH = Object.freeze({
    'chat.plan.title': 'Plan',
    'chat.plan.changed': 'Plan changed',
    'chat.plan.stepChanged': 'Changed',
    'chat.plan.state.pending': 'Waiting',
    'chat.plan.state.working': 'Working on it',
    'chat.plan.state.done': 'Done',
    'chat.plan.state.failed': 'Failed',
    'chat.plan.state.skipped': 'Skipped',
    'chat.plan.progress': 'Step {current} of {total}: {title}',
    'chat.plan.summary': '{done} of {total} steps done',
  });

  function english(key, params = {}) {
    return String(ENGLISH[key] || key).replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? ''));
  }

  function stateOf(step, live) {
    const state = SYMBOLS[step && step.state] ? step.state : 'pending';
    // A stored turn never runs: a step left working was abandoned.
    return !live && state === 'working' ? 'pending' : state;
  }

  // DET-PAP-428 rule 1.
  function project(plan, options = {}) {
    const t = typeof options.t === 'function' ? options.t : english;
    const live = Boolean(options.live);
    const list = plan && Array.isArray(plan.steps) ? plan.steps : [];
    const steps = list.map((step) => {
      const state = stateOf(step, live);
      const detail = state === 'done' ? (step.result || '') : state === 'failed' ? (step.error || '') : '';
      return {
        title: String(step.title || ''),
        state,
        symbol: SYMBOLS[state],
        stateLabel: t('chat.plan.state.' + state),
        detail,
        changed: Boolean(step.changed),
      };
    });
    const total = steps.length;
    const done = steps.filter((step) => step.state === 'done').length;
    let progress = null;
    let summary = null;
    if (live && total) {
      let index = steps.findIndex((step) => step.state === 'working');
      if (index < 0) index = steps.findIndex((step) => step.state === 'pending');
      if (index >= 0) {
        progress = {
          label: t('chat.plan.progress', { current: index + 1, total, title: steps[index].title }),
          value: done,
          max: total,
        };
      }
    }
    if (!progress) summary = t('chat.plan.summary', { done, total });
    return { steps, progress, summary, revised: Number(plan && plan.revision) > 0 };
  }

  function signal(options) {
    const Signal = options.Signal || root.PapyrusSignal;
    if (!Signal) throw new TypeError('PapyrusSignal is required');
    return Signal;
  }

  function stepItem(Signal, document, step, t) {
    const status = step.changed ? [{ text: t('chat.plan.stepChanged'), variant: 'info' }] : undefined;
    const detail = step.detail ? `${step.stateLabel} · ${step.detail}` : step.stateLabel;
    return Signal.listItem({
      document,
      leading: Signal.materialIcon({ document, symbol: step.symbol, size: 20 }),
      tile: Signal.listTile({ document, title: step.title, detail, status }),
      attributes: { 'data-step-state': step.state },
    });
  }

  function body(Signal, document, model, t) {
    const header = document.createElement('div');
    header.className = 'delivery-plan__header';
    const title = document.createElement('strong');
    title.textContent = t('chat.plan.title');
    header.appendChild(title);
    if (model.revised) {
      header.appendChild(Signal.badge({ document, text: t('chat.plan.changed'), variant: 'info', attributes: { 'data-plan-revised': '' } }));
    }
    const steps = Signal.list({
      document,
      embedded: true,
      items: model.steps.map((step) => stepItem(Signal, document, step, t)),
      attributes: { 'data-plan-steps': '' },
    });
    let footer;
    if (model.progress) {
      footer = Signal.progress({ document, label: model.progress.label, value: model.progress.value, max: model.progress.max, attributes: { 'data-plan-progress': '' } });
    } else {
      footer = document.createElement('div');
      footer.className = 'delivery-plan__summary';
      footer.setAttribute('data-plan-summary', '');
      footer.textContent = model.summary || '';
    }
    return [header, steps, footer];
  }

  // DET-PAP-428 rule 2: one entry per turn.
  function render(model, options = {}) {
    const document = options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    const element = document.createElement('div');
    element.className = 'msg assistant delivery-plan';
    element.setAttribute('data-delivery-plan', '');
    for (const part of body(Signal, document, model, t)) element.appendChild(part);
    return element;
  }

  // Later plan events of the same turn change the entry in place; a running
  // Progress keeps its node so its bar does not restart.
  function update(element, model, options = {}) {
    if (!element || !element.hasAttribute || !element.hasAttribute('data-delivery-plan')) return false;
    const document = element.ownerDocument || options.document || root.document;
    const Signal = signal(options);
    const t = typeof options.t === 'function' ? options.t : english;
    const existing = element.querySelector('[data-plan-progress]');
    const parts = body(Signal, document, model, t);
    if (existing && model.progress && Signal.progress.update(existing, {
      label: model.progress.label, value: model.progress.value, max: model.progress.max,
    })) {
      parts[2] = existing;
    }
    element.replaceChildren(...parts);
    return true;
  }

  return { project, render, update, SYMBOLS };
});
