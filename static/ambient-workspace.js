// REQ-PAP-363/364/365 / DET-PAP-357..359 (issue #1092): the browser's pure
// projection of an ambient listening session. The server owns the session;
// this only folds its snapshot and events into what the workspace shows.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.PapyrusAmbientWorkspace = api;
})(typeof globalThis === 'undefined' ? this : globalThis, function () {
  'use strict';
  const RATE = 16000;

  // DET-PAP-357: absent outside document conversations and where listening is
  // not admitted; disabled reasons in precedence turn, dictation, speech-busy.
  function composerAmbientState(input, labels = {}) {
    const say = (key, fallback) => labels[key] || fallback;
    if (!input || !input.admitted || input.conversationKind !== 'document'
      // Issue #1380: like the microphone, absent until speech recognition is
      // ready; anything but true (no read yet, a failed read) counts as not ready.
      || input.speechReady !== true) return { available: false, disabled: false, reason: '' };
    if (input.turnRunning) return { available: true, disabled: true, reason: say('busyTurn', 'Ambient listening is available when the assistant has finished') };
    if (input.dictationActive) return { available: true, disabled: true, reason: say('busyDictation', 'Ambient listening is available when dictation has stopped') };
    if (input.speechBusy) return { available: true, disabled: true, reason: say('busySpeech', 'Ambient listening is already open') };
    return { available: true, disabled: false, reason: '' };
  }

  // Issue #1380 / DET-PAP-357: audio waiting for the stream to open, or for
  // recognition to catch up with that opening, is bounded only against a
  // stream that never answers (300 s, above the server's load and
  // speaker-model deadlines); the 30 s bound of a busy computer applies once
  // the stream is ready and the held audio has first caught up.
  const HELD_FRAMES = 300, OPENING_FRAMES = 3000;
  function heldAudioBound(capture) {
    return capture && capture.streamReady === true && capture.caughtUp === true ? HELD_FRAMES : OPENING_FRAMES;
  }

  // Issue #1380: Listening only once the microphone records and the stream
  // has said it is ready; until then, getting ready.
  function listeningStatus(capture) {
    return capture && capture.microphoneLive === true && capture.streamReady === true ? 'listening' : 'getting-ready';
  }

  function clock(sample) {
    const seconds = Math.floor(Math.max(0, Number(sample) || 0) / RATE);
    return Math.floor(seconds / 3600) + ':' + String(Math.floor(seconds / 60) % 60).padStart(2, '0') + ':' + String(seconds % 60).padStart(2, '0');
  }

  function fromSnapshot(session) {
    const timeline = session.timeline || {};
    return {
      id: session.id,
      documentId: session.document_id,
      startedAt: session.started_at,
      phase: session.phase,
      // Issue #1131: why listening paused by itself (null: the author's Pause).
      reason: session.pause_reason || null,
      feedback: session.feedback || 'needs_model',
      sessionSample: session.session_sample || 0,
      turns: (timeline.turns || []).slice(),
      segments: (timeline.segments || []).slice(),
      items: (timeline.feedback || []).slice(),
      failures: (timeline.failures || []).slice(),
      // Issue #1371: stretches that yielded no text, to recognise again.
      gaps: (timeline.gaps || []).slice(),
      // Issue #1098: the session's speaker-labels switch, and words recognised
      // but not yet attributed (never part of the snapshot).
      diarization: session.diarization !== false,
      waiting: '',
      // Issue #1100: a feedback request is running.
      feedbackRequesting: Boolean(session.feedback_requesting),
      // Issue #1106: the conversation's feedback instructions.
      instructions: String(session.instructions || ''),
      // Issue #1128: background revision is usable, and how far it has come.
      revisionReady: Boolean(session.revision_ready),
      revision: revisionState(session.revision),
      // Issue #1358: this conversation's Feedback and Correct-as-you-go switches.
      feedbackOn: session.feedback_on !== false,
      revisionOn: session.revision_on !== false,
    };
  }

  function revisionState(revision) {
    const r = revision || {};
    return { throughSeq: Number(r.through_seq) || 0, revising: Boolean(r.revising), correcting: Boolean(r.correcting), failed: r.failed ? String(r.failed) : null,
      // Issue #1132: corrections are accepted as they arrive.
      autoAccept: Boolean(r.auto_accept) };
  }

  // Issue #1128 / DET-PAP-357: turns the background revision has not reached.
  function uncorrected(state) {
    const through = (state && state.revision && state.revision.throughSeq) || 0;
    return ((state && state.turns) || []).filter(turn => turn.seq > through).length;
  }

  // Finish offers to correct the rest first only when that can help.
  function offersCorrection(state) {
    return Boolean(state && state.revisionReady && state.revisionOn !== false && ['listening', 'paused'].includes(state.phase)
      && !(state.revision && state.revision.correcting) && uncorrected(state) > 0);
  }

  // Issue #1120 / #1149: how many corrections still wait for a decision.
  function openCorrections(state) {
    return ((state && state.turns) || []).reduce((count, turn) => count
      + (turn.original ? revisionSegments(turn.original, turn.text).filter(s => s.kind === 'change').length : 0)
      + (turn.original_speaker ? 1 : 0), 0);
  }

  // Issue #1149 / DET-PAP-357: the first question Finish asks before the
  // conversation goes into the document, or null when nothing is open.
  function finishStep(state, { open = openCorrections(state), skip = [] } = {}) {
    if (!state) return null;
    const revision = state.revision || {};
    const asks = {
      // Issue #1382: Pause keeps feedback on its way, so a paused session asks too.
      feedback: ['listening', 'paused'].includes(state.phase) && Boolean(state.feedbackRequesting),
      correct: offersCorrection(state),
      correcting: state.phase === 'paused' && Boolean(revision.correcting) && !revision.failed && uncorrected(state) > 0,
      review: open > 0 && !revision.autoAccept,
    };
    return ['feedback', 'correct', 'correcting', 'review'].find(step => asks[step] && !skip.includes(step)) || null;
  }

  // Issue #1371: a known turn updates in place; a new one goes before the
  // first turn that starts later (words recognised again for a gap), which
  // for live listening is always the end.
  function placeTurn(turns, turn) {
    const index = turns.findIndex(entry => entry.seq === turn.seq);
    if (index >= 0) return turns.map((entry, i) => (i === index ? turn : entry));
    const later = turns.findIndex(entry => entry.start_sample > turn.start_sample);
    return later < 0 ? [...turns, turn] : [...turns.slice(0, later), turn, ...turns.slice(later)];
  }

  // Events replace by sequence, so a repeated or extended turn updates in place.
  function apply(state, event) {
    if (!state || !event || typeof event !== 'object') return state;
    const replace = (list, value) => {
      const index = list.findIndex(entry => entry.seq === value.seq);
      return index < 0 ? [...list, value] : list.map((entry, i) => (i === index ? value : entry));
    };
    switch (event.type) {
      case 'snapshot': return fromSnapshot(event.session);
      case 'turn': return { ...state, turns: placeTurn(state.turns, event.turn), sessionSample: Math.max(state.sessionSample, event.turn.end_sample) };
      // Issue #1371: a gap, and its removal once recognised again.
      case 'gap': return { ...state, gaps: replace(state.gaps || [], event.gap) };
      case 'gap_removed': return { ...state, gaps: (state.gaps || []).filter(gap => gap.seq !== event.seq) };
      case 'segment': return { ...state, segments: state.segments.some(s => s.index === event.segment.index) ? state.segments : [...state.segments, event.segment] };
      case 'feedback': return { ...state, items: replace(state.items, event.item), sessionSample: Math.max(state.sessionSample, event.item.anchor_sample) };
      case 'feedback_failed': return { ...state, failures: replace(state.failures, event.failure) };
      // Issue #1149: a stream that ended pauses without cancelling feedback in
      // flight; the server says when a request ends.
      case 'state': return { ...state, phase: event.phase, reason: event.reason || null, waiting: event.phase === 'listening' ? state.waiting : '', feedbackRequesting: ['listening', 'paused'].includes(event.phase) ? state.feedbackRequesting : false };
      case 'feedback_requesting': return { ...state, feedbackRequesting: Boolean(event.requesting) };
      case 'waiting': return { ...state, waiting: String(event.text || '') };
      case 'diarization': return { ...state, diarization: Boolean(event.diarization) };
      case 'switches': return { ...state, feedbackOn: Boolean(event.feedback_on), revisionOn: Boolean(event.revision_on) };
      case 'instructions': return { ...state, instructions: String(event.instructions || '') };
      case 'revision': return { ...state, revision: revisionState(event.revision) };
      default: return state;
    }
  }

  // DET-PAP-359 placement, shared with the inserted section: an item follows
  // the last turn (timeline order) that started at or before its anchor;
  // items before every turn lead. Failures show in the workspace only.
  function rows(state) {
    const turns = state.turns;
    const place = anchor => {
      for (let i = turns.length - 1; i >= 0; i -= 1) if (turns[i].start_sample <= anchor) return i;
      return -1;
    };
    // Issue #1109: a feedback item belongs to the turn it responds to, at the
    // character count recorded when it was requested (null: the turn's end).
    const covered = item => {
      const index = Number.isInteger(item.covered_turn) ? turns.findIndex(turn => turn.seq === item.covered_turn) : -1;
      return index >= 0 ? { index, chars: Number.isInteger(item.covered_chars) ? item.covered_chars : null } : { index: place(item.anchor_sample), chars: null };
    };
    const notes = [
      ...state.items.map(item => ({ kind: 'feedback', seq: item.seq, anchor: item.anchor_sample, text: item.text, ...covered(item) })),
      ...state.failures.map(failure => ({ kind: 'failure', seq: failure.seq, anchor: failure.anchor_sample, text: failure.message, index: place(failure.anchor_sample), chars: null })),
    ].sort((a, b) => a.seq - b.seq);
    const result = [];
    const leading = notes.filter(note => note.index < 0);
    if (leading.length) result.push({ id: 'leading', turn: null, segmentBreak: false, notes: leading });
    // Issue #1371: a gap shows in its place in time, before the first turn
    // that starts after it.
    const gaps = (state.gaps || []).slice().sort((a, b) => a.start_sample - b.start_sample);
    let nextGap = 0;
    const gapsUntil = sample => {
      while (nextGap < gaps.length && gaps[nextGap].start_sample < sample) {
        const gap = gaps[nextGap++];
        result.push({ id: 'gap-' + gap.seq, turn: null, gap, segmentBreak: false, notes: [] });
      }
    };
    turns.forEach((turn, index) => {
      gapsUntil(turn.start_sample);
      result.push({
        id: 'turn-' + turn.seq,
        turn,
        segmentBreak: index > 0 && turn.segment > turns[index - 1].segment,
        // Issue #1131: listening went on in a fresh stream there.
        segmentContinued: (state.segments || []).some(s => s.index === turn.segment && s.reason === 'continued'),
        notes: notes.filter(note => note.index === index),
      });
    });
    gapsUntil(Infinity);
    // Issue #1100: waiting words are never a row; the Hearing line shows them.
    return result;
  }

  // Issue #1131 / DET-PAP-357: a pause the author did not choose says why;
  // what the page itself saw (falling behind, the microphone gone) comes first.
  const PAUSE_CAUSES = ['backlog', 'microphone', 'connection', 'speech'];
  function pauseCause(pageCause, serverReason) {
    if (PAUSE_CAUSES.includes(pageCause)) return pageCause;
    return PAUSE_CAUSES.includes(serverReason) ? serverReason : null;
  }

  // Issue #1381 / DET-PAP-357: the status badge already says Paused, so an
  // author's Pause has no notice; a pause Papyrus made itself says why.
  function pauseNotice(cause) {
    if (!PAUSE_CAUSES.includes(cause)) return null;
    return { id: 'ambient-paused', titleKey: 'ambient.autoPausedTitle', detailKey: 'ambient.autoPaused.' + cause };
  }

  // Issue #1381: a stretch being recognised again says so; a failed attempt
  // says what went wrong; otherwise its time span.
  function gapDetail(gap, labels = {}) {
    if (gap && gap.recognising) return labels.recognising || 'Recognising this stretch again…';
    return (gap && gap.message) || (gap && gap.span) || '';
  }

  // Issue #1383 / DET-PAP-357: Finish waits for feedback on its way without
  // asking; it asks any other open question; with none it finishes.
  function finishBegins(step) {
    if (step === 'feedback') return 'wait-feedback';
    return step ? 'ask' : 'finish';
  }

  function heading(date, locale, template) {
    const when = new Intl.DateTimeFormat(locale || undefined, { dateStyle: 'long', timeStyle: 'short' }).format(date);
    return String(template || 'Conversation, {date}').replace('{date}', when);
  }

  // Issue #1120 / DET-PAP-357: a revised turn as `same` and `change`
  // segments, from a word-level longest common subsequence. Words that differ
  // only in leading or trailing punctuation are the same word, and a
  // stand-alone mark ("%", "–") is spacing, not a correction.
  const bare = word => word.replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, '');
  const sameWord = (x, y) => x === y || (bare(x) !== '' && bare(x) === bare(y));
  function revisionSegments(original, text) {
    const a = String(original || '').split(/\s+/).filter(Boolean), b = String(text || '').split(/\s+/).filter(Boolean);
    const table = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
    for (let i = a.length - 1; i >= 0; i -= 1) {
      for (let j = b.length - 1; j >= 0; j -= 1) {
        table[i][j] = sameWord(a[i], b[j]) ? table[i + 1][j + 1] + 1 : Math.max(table[i + 1][j], table[i][j + 1]);
      }
    }
    const segments = [];
    const same = (heard, word) => {
      const last = segments[segments.length - 1];
      if (last && last.kind === 'same') { if (heard !== null) last.heard.push(heard); last.words.push(word); }
      else segments.push({ kind: 'same', heard: heard === null ? [] : [heard], words: [word] });
    };
    const change = (heard, corrected) => {
      const last = segments[segments.length - 1];
      if (last && last.kind === 'change') { if (heard !== null) last.heard.push(heard); if (corrected !== null) last.corrected.push(corrected); }
      else segments.push({ kind: 'change', heard: heard === null ? [] : [heard], corrected: corrected === null ? [] : [corrected] });
    };
    let i = 0, j = 0;
    while (i < a.length || j < b.length) {
      if (i < a.length && j < b.length && sameWord(a[i], b[j])) { same(a[i], b[j]); i += 1; j += 1; }
      else if (j < b.length && (i === a.length || table[i][j + 1] >= table[i + 1][j])) {
        if (bare(b[j]) === '') same(null, b[j]); else change(null, b[j]);
        j += 1;
      } else {
        if (bare(a[i]) === '') { const last = segments[segments.length - 1]; if (last) last.heard.push(a[i]); else same(a[i], ''); }
        else change(a[i], null);
        i += 1;
      }
    }
    let index = 0;
    for (const segment of segments) {
      if (segment.kind === 'change') segment.index = index++;
      if (segment.kind === 'same') segment.words = segment.words.filter(Boolean);
    }
    return segments;
  }
  const joined = parts => parts.flat().filter(Boolean).join(' ');
  // Accepting a change makes the original agree with the text there;
  // rejecting it puts the heard words back into the text.
  function acceptRevision(original, text, index) {
    return joined(revisionSegments(original, text).map(s => s.kind === 'same' ? s.heard : (s.index === index ? s.corrected : s.heard)));
  }
  function rejectRevision(original, text, index) {
    return joined(revisionSegments(original, text).map(s => s.kind === 'same' ? s.words : (s.index === index ? s.heard : s.corrected)));
  }
  // Issue #1126 / DET-PAP-357: how loud a 100 ms capture frame is, as 0…1
  // over −70…0 dBFS, and whether the microphone has delivered only silence.
  const SILENT_RMS = Math.pow(10, -70 / 20);
  const SILENT_AFTER_MS = 8000;
  function frameRms(frame) {
    if (!frame || !frame.length) return 0;
    let sum = 0;
    for (let i = 0; i < frame.length; i += 1) sum += frame[i] * frame[i];
    return Math.sqrt(sum / frame.length);
  }
  function inputLevel(frame) {
    const rms = frameRms(frame);
    if (rms <= SILENT_RMS) return 0;
    return Math.max(0, Math.min(1, 1 + (20 * Math.log10(rms)) / 70));
  }
  // `push(frame, ms)` returns `true` or `false` when the silent state changes,
  // and `null` otherwise.
  function silenceTracker() {
    let quietMs = 0, silent = false;
    return {
      push(frame, ms) {
        if (frameRms(frame) < SILENT_RMS) {
          quietMs += ms;
          if (!silent && quietMs >= SILENT_AFTER_MS) { silent = true; return true; }
          return null;
        }
        quietMs = 0;
        if (silent) { silent = false; return false; }
        return null;
      },
      get silent() { return silent; },
    };
  }

  return Object.freeze({ RATE, composerAmbientState, heldAudioBound, listeningStatus, pauseNotice, gapDetail, finishBegins, clock, fromSnapshot, apply, rows, heading, revisionSegments, acceptRevision, rejectRevision, inputLevel, silenceTracker, pauseCause, uncorrected, offersCorrection, openCorrections, finishStep });
});
