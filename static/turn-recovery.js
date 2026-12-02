// Papyrus turn recovery (REQ-PAP-402 / DET-PAP-404 / UT-PAP-970, issue #1597).
// Which recovery buttons the latest turn of a dialog offers. Pure over the
// stored turns: the live error and done events are fed in as the turns they
// record, so the dialog decides once, live and after a reload alike.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusTurnRecovery = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Only the latest turn offers anything, and only when the instruction it
  // answered is right before it: Try again resends that instruction and names
  // the failure it replaces; Continue quotes it.
  function actions(turns) {
    const list = Array.isArray(turns) ? turns : [];
    const last = list[list.length - 1];
    const before = list[list.length - 2];
    if (!last || last.role !== 'assistant' || !before || before.role !== 'user') return [];
    const request = typeof before.text === 'string' ? before.text : '';
    if (!request.trim()) return [];
    // REQ-PAP-423 / DET-PAP-428 rule 5 (issue #1702): a plan that paused on
    // a failed step or was stopped offers Continue at its next unfinished step.
    const steps = last.plan && Array.isArray(last.plan.steps) ? last.plan.steps : [];
    if ((last.notice === 'plan_paused' || last.notice === 'stopped') && steps.some((step) => step && step.state !== 'done')) {
      return [{ kind: 'continue_plan' }];
    }
    if (last.retryable === true) {
      return [{ kind: 'try_again', instruction: request, replaces: last.timestamp || null }];
    }
    if (last.notice === 'interrupted') return [{ kind: 'continue', request }];
    return [];
  }

  return { actions };
});
