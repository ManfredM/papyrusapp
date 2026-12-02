// Transient, provider-displayable reasoning-summary state (REQ-PAP-047).
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusReasoningSummary = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  function create(limit = 4000) {
    let text = '';
    let answerVisible = false;
    return {
      phase() {
        answerVisible = false;
        text = '';
      },
      push(fragment) {
        if (!fragment) return null;
        text = Array.from(text + fragment).slice(-limit).join('');
        return answerVisible ? null : text;
      },
      output() {
        answerVisible = true;
        text = '';
      },
      activity() {
        answerVisible = false;
        text = '';
      },
    };
  }

  // REQ-PAP-047 / DET-PAP-016 4a2 (issue #1619): the composer label for what
  // the model is doing inside one long step, with the step's whole minutes.
  const ACTIVITY_KEYS = {
    thinking: 'activity.thinking',
    searching: 'activity.searching',
    writing: 'activity.writing',
    reconnecting: 'activity.reconnecting',
  };
  const QUERY_LIMIT = 60;

  function modelActivityLabel(t, activity, query, minutes) {
    const key = ACTIVITY_KEYS[activity];
    if (!key) return '';
    let label;
    const text = activity === 'searching' && typeof query === 'string' ? query.trim() : '';
    if (text) {
      const chars = Array.from(text);
      const cut = chars.length > QUERY_LIMIT ? chars.slice(0, QUERY_LIMIT - 1).join('') + '…' : text;
      label = t('activity.searchingFor', { query: cut });
    } else {
      label = t(key);
    }
    const whole = Math.floor(Number(minutes) || 0);
    return whole >= 1 ? t('activity.minutes', { label, minutes: whole }) : label;
  }

  // REQ-PAP-047 / DET-PAP-016 4a3 (issue #1662): while a turn waits for its
  // research tasks, the activity is their progress, then the writing.
  // `states` holds one entry per task started in this turn: 'settled' once it
  // finished, stopped, could not finish or needs a look; anything else runs.
  function researchActivityLabel(t, states) {
    const list = Array.isArray(states) ? states : [];
    if (!list.length) return '';
    const done = list.filter(state => state === 'settled').length;
    return done < list.length
      ? t('activity.researching', { done, total: list.length })
      : t('activity.writingFromResearch');
  }

  // REQ-PAP-437 / DET-PAP-452 (issue #1810): once a turn has run a minute,
  // its label adds how long the whole turn has run and how many steps (tool
  // calls) it has taken. It names no limit: nothing ends the turn but Stop.
  function turnProgressLabel(t, label, minutes, steps) {
    const text = label == null ? '' : String(label);
    const whole = Number.isFinite(Number(minutes)) ? Math.floor(Number(minutes)) : 0;
    if (!text || whole < 1) return text;
    const count = Number.isInteger(steps) && steps > 0 ? steps : 0;
    return count
      ? t('activity.turnProgress', { label: text, minutes: whole, steps: count })
      : t('activity.turnMinutes', { label: text, minutes: whole });
  }

  // One per turn. Only a model that runs on this computer gets the addition;
  // a hosted turn keeps its labels, including one long step's own minutes.
  function createTurnProgress(options) {
    const local = Boolean(options && options.local);
    const now = options && typeof options.now === 'function' ? options.now : Date.now;
    const started = now();
    let steps = 0;
    let base = '';
    const withProgress = (t, text) => (local ? turnProgressLabel(t, text, (now() - started) / 60000, steps) : text);
    return {
      local,
      step() { steps += 1; },
      label(t, text) {
        base = text == null ? '' : String(text);
        return withProgress(t, base);
      },
      current(t) { return base ? withProgress(t, base) : ''; },
    };
  }

  return { create, modelActivityLabel, researchActivityLabel, turnProgressLabel, createTurnProgress, ACTIVITY_KEYS };
});
