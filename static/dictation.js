// Papyrus — composer dictation core (issue #317, DET-PAP-155, REQ-PAP-164).
// Served at /dictation.js, embedded in the binary via include_str!, loaded
// before app.js.
//
// PURE + TESTABLE core (UT-PAP-195). Everything that decides what lands in
// the composer — and when the microphone exists at all — lives here as
// plain functions, so what the author sees is a deterministic function of
// what the model committed and where their caret and selection were. The
// capture plumbing (getUserMedia, AudioContext, the worklet, the
// WebSocket) stays in app.js; nothing here touches the DOM.
(function (root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.PapyrusDictation = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // REQ-PAP-168 via DET-PAP-151: the microphone follows `can_dictate` — the
  // serving bit — and nothing else. Every other shape (another state, a
  // missing payload, an older server without the field) hides the control:
  // absence is the safe direction, and a control that should not work must
  // not exist.
  function micVisible(payload) {
    return !!(payload && payload.can_dictate === true);
  }

  // 100 ms of 16 kHz mono per wire frame.
  const FRAME_SAMPLES = 1600;

  // Accumulate worklet buffers into exact wire frames, carrying the
  // remainder across pushes so no sample is dropped or duplicated.
  function makeChunker(frameSamples) {
    const size = frameSamples || FRAME_SAMPLES;
    let carry = new Float32Array(0);
    return {
      push(samples) {
        const joined = new Float32Array(carry.length + samples.length);
        joined.set(carry, 0);
        joined.set(samples, carry.length);
        const frames = [];
        let offset = 0;
        while (joined.length - offset >= size) {
          frames.push(joined.slice(offset, offset + size));
          offset += size;
        }
        carry = joined.slice(offset);
        return frames;
      },
      pending() {
        return carry.slice();
      },
    };
  }

  // One wire frame: little-endian f32, explicitly, whatever the platform.
  function frameToBytes(samples) {
    const bytes = new ArrayBuffer(samples.length * 4);
    const view = new DataView(bytes);
    for (let i = 0; i < samples.length; i += 1) {
      view.setFloat32(i * 4, samples[i], true);
    }
    return bytes;
  }

  const MAX_IN_FLIGHT = 5;
  const MAX_LOCAL_QUEUE = 15;

  // Credit-based capture flow (REQ-PAP-164). The server ACK means inference
  // finished, not merely that a socket accepted bytes. At 100 ms per frame,
  // five admitted plus fifteen local frames bound all pending audio to 2 s.
  function makeFlow(maxInFlight, maxQueued) {
    return {
      maxInFlight: maxInFlight === undefined ? MAX_IN_FLIGHT : maxInFlight,
      maxQueued: maxQueued === undefined ? MAX_LOCAL_QUEUE : maxQueued,
      nextSequence: 0,
      inFlight: [],
      queue: [],
      stopping: false,
      overloaded: false,
      stopSent: false,
    };
  }

  function flowCounts(flow) {
    return {
      inFlight: flow.inFlight.length,
      queued: flow.queue.length,
      stopping: flow.stopping,
      overloaded: flow.overloaded,
    };
  }

  function offerFrame(flow, bytes) {
    if (flow.stopping) return { send: [], overload: false, queued: false };
    if (flow.inFlight.length >= flow.maxInFlight && flow.queue.length >= flow.maxQueued) {
      flow.stopping = true;
      flow.overloaded = true;
      flow.queue.length = 0; // only unsent audio is discarded
      return { send: [], overload: true, queued: false };
    }
    const frame = { sequence: flow.nextSequence, bytes };
    flow.nextSequence += 1;
    if (flow.inFlight.length < flow.maxInFlight) {
      flow.inFlight.push(frame);
      return { send: [frame], overload: false, queued: false };
    }
    flow.queue.push(frame);
    return { send: [], overload: false, queued: true };
  }

  function stopIfDrained(flow) {
    if (flow.stopping && !flow.stopSent && flow.inFlight.length === 0 && flow.queue.length === 0) {
      flow.stopSent = true;
      return true;
    }
    return false;
  }

  function requestStop(flow, overload) {
    flow.stopping = true;
    if (overload) {
      flow.overloaded = true;
      flow.queue.length = 0;
    }
    return { stop: stopIfDrained(flow) };
  }

  function acceptAck(flow, sequence) {
    if (!flow.inFlight.length || flow.inFlight[0].sequence !== sequence) {
      return { send: [], stop: false, invalid: true };
    }
    flow.inFlight.shift();
    const send = [];
    if (!flow.overloaded && flow.queue.length) {
      const frame = flow.queue.shift();
      flow.inFlight.push(frame);
      send.push(frame);
    }
    return { send, stop: stopIfDrained(flow), invalid: false };
  }

  function wireFrame(sequence, pcm) {
    const payload = pcm instanceof ArrayBuffer ? pcm : frameToBytes(pcm);
    const bytes = new ArrayBuffer(4 + payload.byteLength);
    const view = new DataView(bytes);
    view.setUint32(0, sequence, true);
    new Uint8Array(bytes, 4).set(new Uint8Array(payload));
    return bytes;
  }

  // Typing semantics (REQ-PAP-164): the FIRST committed emission of a
  // session replaces the selection that was active at press — captured
  // once, because later emissions must not re-read a selection the author
  // has since moved — and everything after lands at the caret.
  function makeSession() {
    return { firstInsert: true, done: false };
  }

  function planInsertion(session, hadSelectionAtPress) {
    const firstOfSession = session.firstInsert === true;
    const replaceSelection = firstOfSession && hadSelectionAtPress === true;
    session.firstInsert = false;
    return { replaceSelection, firstOfSession };
  }

  // The model's deltas carry their own spacing: a token that starts a word
  // arrives with its leading space, and a token that continues a word
  // arrives bare — so BETWEEN deltas nothing may ever be added, or long
  // words shatter ("Ibuprofen" → "ib up rofen", the owner's finding). The
  // only seam this function owns is the SESSION's first insertion against
  // whatever already sits in the composer: join a word onto a word with one
  // space, and never open an empty composer with the model's own leading
  // space.
  function joinText(prevChar, text, firstOfSession) {
    if (!text) return '';
    if (!firstOfSession) return text;
    const boundary = !prevChar || /\s/.test(prevChar);
    if (boundary) return text.replace(/^\s+/, '');
    if (/^\s/.test(text)) return text;
    if (/^[.,;:!?)\]}»…]/.test(text)) return text;
    return ' ' + text;
  }

  // How far the composer must scroll so the caret stays in view after a
  // programmatic insertion. Typing scrolls natively; execCommand does not,
  // so a filling composer silently ran past its visible bottom under
  // dictation (owner-observed). Positive scrolls down, negative up, zero
  // when the caret already sits inside the box.
  function scrollAdjustment(caret, box) {
    if (!caret || !box) return 0;
    if (caret.bottom > box.bottom) return caret.bottom - box.bottom;
    if (caret.top < box.top) return caret.top - box.top;
    return 0;
  }

  // Fold one server frame. The listening acknowledgement — sent once the
  // session is genuinely open, model loaded (DET-PAP-154) — surfaces as its
  // own cue so the control can stop claiming readiness it does not have.
  // Committed text before `done` inserts; the done frame's tail is the LAST
  // insertion of the session; anything after done is discarded — the
  // session is over, whatever else arrives.
  function acceptFrame(session, frame) {
    if (session.done || !frame) return { texts: [], closed: session.done };
    if (frame.listening === true) {
      return { texts: [], closed: false, listening: true };
    }
    if (frame.error) {
      session.done = true;
      return { texts: [], closed: true, error: String(frame.error) };
    }
    if (frame.done === true) {
      session.done = true;
      const tail = typeof frame.text === 'string' && frame.text !== '' ? [frame.text] : [];
      return { texts: tail, closed: true };
    }
    if (typeof frame.text === 'string' && frame.text !== '') {
      return { texts: [frame.text], closed: false };
    }
    return { texts: [], closed: false };
  }

  // REQ-PAP-351: one explicit capture, owned by one conversation.
  function makeListeningPreparation() {
    let armed = null;
    return {
      arm(owner) { armed = owner || null; },
      clear() { armed = null; },
      consume(owner) { const ready = Boolean(owner && armed === owner); armed = null; return ready; },
    };
  }

  return {
    makeListeningPreparation,
    FRAME_SAMPLES,
    MAX_IN_FLIGHT,
    MAX_LOCAL_QUEUE,
    micVisible,
    makeChunker,
    frameToBytes,
    makeFlow,
    flowCounts,
    offerFrame,
    requestStop,
    acceptAck,
    wireFrame,
    makeSession,
    planInsertion,
    joinText,
    scrollAdjustment,
    acceptFrame,
  };
});
