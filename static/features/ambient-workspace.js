  // REQ-PAP-363..365 / DET-PAP-357..359 (issue #1092): the ambient listening
  // workspace. The server owns the session; this renders it, captures audio
  // and sends the author's actions. `var` keeps the state readable from the
  // shell's earlier fragments before this one has run.
  var ambientView = null;
  function ambientOwnsDocument() { return Boolean(ambientView); }
  function ambientComposerState() {
    try {
      return PapyrusAmbientWorkspace.composerAmbientState({
        admitted: ambientListeningAdmitted,
        conversationKind: activeConversationBinding().kind,
        turnRunning: Boolean(chatComposerData.busy),
        dictationActive: Boolean(dictationComposerState.opening || dictationComposerState.recording),
        speechBusy: Boolean(ambientView),
        // Issue #1380: like the microphone, only once speech recognition is ready.
        speechReady: dictationStatus ? dictationStatus.can_listen : false,
      }, { busyTurn: t('ambient.busyTurn'), busyDictation: t('ambient.busyDictation'), busySpeech: t('ambient.busySpeech') });
    } catch (_) {
      return { available: false, disabled: false, reason: '' };
    }
  }

  function ambientApiBase(view) {
    return '/documents/' + encodeURIComponent(view.documentId) + '/ambient-sessions/' + encodeURIComponent(view.state.id);
  }

  async function openAmbientWorkspace() {
    if (ambientView || typeof current === 'undefined' || !current || activeConversationBinding().kind !== 'document') return;
    const documentId = current.id;
    let session;
    try {
      session = await api('/documents/' + encodeURIComponent(documentId) + '/ambient-sessions', { method: 'POST' });
    } catch (error) {
      status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
      return;
    }
    if (ambientView || !current || current.id !== documentId) return;
    ambientView = { documentId, title: current.title || '', state: PapyrusAmbientWorkspace.fromSnapshot(session),
      events: null, capture: null, busy: false, dialog: null, tick: null, listeningSince: null };
    renderAmbientWorkspace();
    subscribeAmbientEvents(ambientView);
    updateChatComposer({});
    // Issue #1102: speech recognition gets ready now; the microphone waits for Start.
    const view = ambientView;
    if (['ready', 'listening', 'paused'].includes(view.state.phase)) {
      view.capture = ambientCapture(view);
      // The microphone opens with the workspace (owner decision); nothing is
      // kept or sent before Start.
      prepareAmbient(view, Promise.all([view.capture.prepare(), view.capture.connectMicrophone()]));
    }
  }

  function closeAmbientView() {
    const view = ambientView;
    if (!view) return;
    ambientView = null;
    if (view.events) view.events.abort();
    if (view.capture) view.capture.close();
    clearInterval(view.tick);
    if (view.resize) view.resize.disconnect();
    // Issue #1100: the modal closes; the empty mount stays for the next session.
    if (view.dialog) {
      view.dialog.__papyrusDialogActions = {};
      if (view.dialog.open) view.dialog.close();
      view.dialog.replaceChildren();
    }
    updateChatComposer({});
  }

  async function subscribeAmbientEvents(view) {
    const controller = new AbortController();
    view.events = controller;
    try {
      const response = await fetch('/api' + ambientApiBase(view) + '/events', {
        headers: { Authorization: 'Bearer ' + token }, signal: controller.signal,
      });
      if (!response.ok || !response.body) return;
      const reader = response.body.getReader();
      const decoder = new TextDecoder();
      let buffer = '';
      while (ambientView === view) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        const lines = buffer.split('\n');
        buffer = lines.pop();
        for (const line of lines) {
          if (!line.trim()) continue;
          let event;
          try { event = JSON.parse(line); } catch (_) { continue; }
          if (ambientView !== view) return;
          const before = view.state.phase;
          view.state = PapyrusAmbientWorkspace.apply(view.state, event);
          if (event.type === 'state' && view.state.phase === 'paused' && before === 'listening' && view.capture) {
            view.capture.pause(); // the server ended the stream (failure or its bound)
          }
          // Issue #1355: the session ended elsewhere (another window, or a
          // Finish whose answer was lost); this page's own Finish and Discard
          // close the workspace themselves when answered.
          if (event.type === 'state' && ['finished', 'discarded'].includes(view.state.phase) && !view.busy) {
            closeAmbientView();
            status(t('ambient.alreadyEnded'));
            return;
          }
          // Issue #1100: waiting words touch only the Hearing line. A failed
          // render is reported but never ends the event stream.
          try {
            if (event.type === 'waiting') updateAmbientHearing(view);
            else renderAmbientWorkspace();
          } catch (error) {
            console.error('[ambient] could not show an update', error);
          }
          continueAmbientFinish(view);
        }
      }
    } catch (error) {
      if (error && error.name === 'AbortError') return;
    }
  }

  // ---- Capture: the dictation wire, bound to one ambient session. Pause
  // releases the microphone but keeps the socket, so speakers stay stable.
  function ambientCapture(view) {
    const capture = { ctx: null, ws: null, media: null, source: null, node: null, flow: PapyrusDictation.makeFlow(), listening: false, closed: false, done: null,
      backlog: [], stopWhenDrained: false,
      // Issue #1102: the microphone is open from the start; audio is kept only
      // while collecting (from a Start/Resume click until Pause) and sent only
      // once the server has confirmed it listens (armed).
      collecting: false, armed: false };
    // Issue #1102 / DET-PAP-357: audio recorded before the stream listens is
    // kept (at most 30 s) and handed to the credit flow a few frames at a time.
    const QUEUE_SLACK = 10;
    // Issue #1358 / DET-PAP-357: how far listening is behind is the audio this
    // page holds, 100 ms a frame. Once the opening audio has been caught up,
    // 10 s held shows the hint; it goes once at most 1 s is held.
    const BEHIND_FRAMES = 100, CAUGHT_UP_FRAMES = 10;
    const measure = () => {
      if (!capture.armed || !capture.listening) return;
      const counts = PapyrusDictation.flowCounts(capture.flow);
      const held = capture.backlog.length + counts.queued + counts.inFlight;
      if (held <= CAUGHT_UP_FRAMES) capture.caughtUp = true;
      const behind = view.behind ? held > CAUGHT_UP_FRAMES : Boolean(capture.caughtUp) && held >= BEHIND_FRAMES;
      if (behind !== Boolean(view.behind)) { view.behind = behind; renderAmbientWorkspace(); }
    };
    const pump = () => {
      if (!capture.ws || capture.ws.readyState !== 1 || !capture.listening || !capture.armed) return;
      while (capture.backlog.length && PapyrusDictation.flowCounts(capture.flow).queued < QUEUE_SLACK) {
        const offered = PapyrusDictation.offerFrame(capture.flow, capture.backlog.shift());
        for (const frame of offered.send) capture.ws.send(PapyrusDictation.wireFrame(frame.sequence, frame.bytes));
        if (offered.overload) return fail(t('dictation.micOverloaded'));
      }
      if (!capture.backlog.length && capture.stopWhenDrained) {
        capture.stopWhenDrained = false;
        const stopping = PapyrusDictation.requestStop(capture.flow, false);
        if (stopping.stop) capture.ws.send(JSON.stringify({ stop: true }));
      }
    };
    const fail = fact => {
      if (capture.closed) return;
      status(t('ambient.failed', { fact }), true);
      // Issue #1175: the server pauses by itself only when it was hearing this
      // socket. A failure while the stream is still being prepared — or while
      // Start/Resume is still on its way — must pause from here, or listening
      // stays on with no microphone.
      const heard = capture.listening;
      capture.failed = fact;
      capture.release();
      capture.closeSocket();
      if (!heard && ambientView === view && view.state.phase === 'listening') {
        api(ambientApiBase(view) + '/pause', { method: 'POST' })
          .then(state => {
            if (ambientView !== view || !state || !state.phase) return;
            view.state = { ...view.state, phase: state.phase };
            renderAmbientWorkspace();
          })
          .catch(() => {});
      }
    };
    capture.release = () => {
      try { capture.source && capture.source.disconnect(); } catch (_) {}
      try { capture.node && capture.node.disconnect(); } catch (_) {}
      if (capture.media) capture.media.getTracks().forEach(track => track.stop());
      capture.media = null; capture.source = null; capture.node = null;
      view.microphoneLive = false;
    };
    capture.closeSocket = () => {
      if (capture.ws && capture.ws.readyState <= 1) try { capture.ws.close(); } catch (_) {}
      capture.ws = null;
      capture.listening = false;
      if (capture.done) { capture.done(); capture.done = null; }
    };
    capture.connectMicrophone = async () => {
      // Issue #1099 / DET-PAP-357: the whole room, including voices from the
      // speakers — no echo cancellation, noise suppression or automatic gain.
      // Issue #1369 / DET-PAP-358: automatic volume and noise reduction follow
      // the Settings switches (both off when they cannot be read); removing
      // the computer's own sound stays off.
      const microphone = await api('/ambient/settings').then(settings => settings.microphone || {}, () => ({}));
      const media = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: false, noiseSuppression: microphone.noise_suppression === true, autoGainControl: microphone.auto_gain === true, channelCount: 1 } });
      await capture.audio();
      if (capture.closed || ambientView !== view) { media.getTracks().forEach(track => track.stop()); return; }
      capture.media = media;
      const track = media.getAudioTracks()[0];
      // Issue #1131: a microphone unplugged or switched away ends listening
      // with that reason, instead of silence.
      if (track) track.addEventListener('ended', () => {
        if (capture.closed || capture.media !== media) return;
        view.pauseCause = 'microphone';
        fail(t('ambient.autoPaused.microphone'));
      });
      const applied = track && typeof track.getSettings === 'function' ? track.getSettings() : {};
      view.speakersFiltered = applied.echoCancellation === true;
      if (view.speakersFiltered) renderAmbientWorkspace();
      capture.source = capture.ctx.createMediaStreamSource(media);
      capture.node = new AudioWorkletNode(capture.ctx, 'papyrus-dictation');
      capture.node.port.onmessage = event => {
        if (!capture.closed) observeAmbientInput(view, event.data, capture);
        if (capture.closed || !capture.media || !capture.collecting) return; // discarded
        // Issue #1102: every frame passes the backlog, so the speech engine can
        // catch up on the opening audio without the credit flow overloading;
        // only more than 30 s of waiting audio stops the capture.
        capture.backlog.push(PapyrusDictation.frameToBytes(event.data));
        // Issue #1380: audio held while the stream opens has its own bound.
        if (capture.backlog.length > PapyrusAmbientWorkspace.heldAudioBound({ streamReady: capture.listening, caughtUp: capture.caughtUp })) { view.pauseCause = 'backlog'; return fail(t('ambient.backlogFull')); }
        pump();
        measure();
      };
      view.microphoneLive = true;
      renderAmbientWorkspace();
      capture.source.connect(capture.node);
      capture.node.connect(capture.ctx.destination);
    };
    // Issue #1102 / DET-PAP-357: everything but the microphone, done when the
    // workspace opens, so Start only switches the microphone on.
    capture.audio = () => {
      if (!capture.ctx) {
        try { capture.ctx = new AudioContext({ sampleRate: 16000 }); }
        catch (_) { capture.ctx = new AudioContext(); }
        capture.worklet = capture.ctx.audioWorklet.addModule('/dictation-worklet.js');
      }
      return capture.worklet;
    };
    capture.prepare = () => {
      // Issue #1355: a workspace closed while Start was on its way opens nothing.
      if (capture.closed) return Promise.resolve();
      if (capture.preparing) return capture.preparing;
      const preparing = capture.preparing = (async () => {
      await capture.audio();
      if (!capture.ws) {
        capture.flow = PapyrusDictation.makeFlow();
        if (!capture.media) capture.backlog = [];
        const ticket = (await api('/dictation/ticket', { method: 'POST' })).ticket;
        await new Promise((resolve, reject) => {
          const ws = new WebSocket('ws://' + location.host + '/dictation/stream');
          ws.binaryType = 'arraybuffer';
          capture.ws = ws;
          ws.onopen = () => ws.send(JSON.stringify({ ticket, rate: capture.ctx.sampleRate, ambient_session: view.state.id }));
          ws.onmessage = event => {
            if (capture.ws !== ws) return; // a socket replaced by reopen
            let frame;
            try { frame = JSON.parse(event.data); } catch (_) { return; }
            if (Number.isInteger(frame.ack)) {
              const ack = PapyrusDictation.acceptAck(capture.flow, frame.ack);
              if (ack.invalid) return fail('invalid audio acknowledgement');
              for (const next of ack.send) ws.send(PapyrusDictation.wireFrame(next.sequence, next.bytes));
              if (ack.stop) ws.send(JSON.stringify({ stop: true }));
              pump();
              measure();
              return;
            }
            // Issue #1380: the badge and notice follow the stream's readiness.
            if (frame.listening === true) { capture.listening = true; resolve(); pump(); if (ambientView === view) renderAmbientWorkspace(); return; }
            // Issue #1371: recognition runs behind the microphone after a
            // restart; everything is kept. While stopping, waiting goes on.
            if (Number.isInteger(frame.behind)) {
              const behind = frame.behind > 0;
              if (behind !== Boolean(view.catchingUp)) { view.catchingUp = behind; renderAmbientWorkspace(); }
              if (capture.done && capture.extendStop) capture.extendStop();
              return;
            }
            if (frame.error) { reject(new Error(String(frame.error))); fail(String(frame.error)); return; }
            if (frame.done === true) capture.closeSocket();
          };
          ws.onclose = () => {
            reject(new Error(t('ambient.streamClosed')));
            if (capture.ws !== ws) return; // a socket replaced by reopen
            capture.release(); capture.closeSocket();
          };
          ws.onerror = () => {};
        });
      }
      })().finally(() => { if (capture.preparing === preparing) capture.preparing = null; });
      return preparing;
    };
    capture.start = async () => {
      // The microphone opens at once; what it hears waits if the stream is
      // still being prepared (issue #1102).
      const prepared = capture.prepare();
      const microphone = capture.media ? Promise.resolve() : capture.connectMicrophone();
      capture.audio();
      if (capture.ctx.state === 'suspended') await capture.ctx.resume();
      await Promise.all([prepared, microphone]);
      capture.armed = true;
      pump();
    };
    // Issue #1102: collect from the click, before the server has answered.
    capture.collect = () => { capture.collecting = true; capture.failed = null; };
    // Pause keeps the microphone open; leftover audio from before Pause is
    // dropped once the server has paused.
    capture.hold = () => { capture.collecting = false; };
    capture.disarm = () => { capture.armed = false; capture.backlog = []; capture.caughtUp = false; view.behind = false; };
    // Issue #1102: a speaker-labels change before Start prepares the stream again.
    capture.reopen = () => { capture.closeSocket(); capture.preparing = null; return capture.prepare(); };
    capture.pause = () => { capture.hold(); capture.disarm(); };
    // Finish: let the already spoken tail be transcribed before the section is written.
    capture.stop = () => new Promise(resolve => {
      capture.release();
      view.microphoneLive = false;
      if (!capture.ws || capture.ws.readyState !== 1) { capture.closeSocket(); resolve(); return; }
      capture.done = resolve;
      // Issue #1102: held audio is sent before the stream is asked to stop;
      // after Pause nothing is held, so the stop goes out at once.
      capture.collecting = false;
      if (!capture.armed) { capture.backlog = []; capture.armed = true; }
      capture.stopWhenDrained = true;
      pump();
      // Issue #1371: while the server reports it is still catching up, the
      // wait goes on; 10 s after its last word on that, it ends.
      let timer = setTimeout(() => { if (capture.done === resolve) capture.closeSocket(); }, 10000 + capture.backlog.length * 100);
      capture.extendStop = () => {
        clearTimeout(timer);
        timer = setTimeout(() => { if (capture.done === resolve) capture.closeSocket(); }, 10000);
      };
    });
    capture.close = () => { capture.closed = true; capture.release(); capture.closeSocket(); };
    return capture;
  }

  // Issue #1102: "Getting ready…" while speech recognition is being prepared.
  function prepareAmbient(view, preparing) {
    view.preparing = true;
    renderAmbientWorkspace();
    preparing.then(() => {
      if (ambientView !== view) return;
      view.preparing = false;
      renderAmbientWorkspace();
    }, error => {
      if (ambientView !== view) return;
      view.preparing = false;
      renderAmbientWorkspace();
      status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
    });
  }

  // Issue #1098 / DET-PAP-357: the server refuses the change once listening.
  // Issue #1106 / DET-PAP-358: save this conversation's instructions; they
  // apply from the next feedback request.
  async function saveAmbientInstructions(view) {
    const field = view.dialog && view.dialog.querySelector('#ambient-instructions-text');
    if (!field) return;
    const save = view.dialog.querySelector('#ambient-instructions-save');
    if (save) save.disabled = true;
    try {
      const session = await api(ambientApiBase(view), { method: 'PATCH', body: JSON.stringify({ instructions: field.value }) });
      if (ambientView !== view) return;
      view.state = { ...view.state, instructions: String(session.instructions || '') };
      updateAmbientInstructions(view, true);
    } catch (error) {
      if (save) save.disabled = false;
      status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
    }
  }

  // Issue #1106: the disclosure is never replaced; only its saved text and
  // disabled states follow the session. An unsaved edit is kept unless
  // `replace` (after this view saved it).
  function updateAmbientInstructions(view, replace) {
    const live = view.dialog;
    const field = live && live.querySelector('#ambient-instructions-text');
    if (!field) return;
    // Only a real change touches the field, so a render never disturbs the
    // author's typing, caret or selection.
    const saved = view.state.instructions || '';
    const before = field.getAttribute('data-saved');
    const editable = !view.busy && ['ready', 'listening', 'paused'].includes(view.state.phase);
    if (before === saved && field.disabled === !editable && !replace) return;
    const dirty = field.value !== before;
    if (before !== saved) field.setAttribute('data-saved', saved);
    if ((replace || !dirty) && field.value !== saved) field.value = saved;
    if (field.disabled !== !editable) field.disabled = !editable;
    field.dispatchEvent(new Event('input'));
  }

  async function setAmbientDiarization(view, on) {
    const session = await api(ambientApiBase(view), { method: 'PATCH', body: JSON.stringify({ diarization: Boolean(on) }) });
    if (ambientView !== view) return;
    view.state = { ...view.state, diarization: session.diarization !== false };
    renderAmbientWorkspace();
    // Issue #1102: the prepared stream follows the chosen speaker-labels mode.
    // Issue #1358: once started, the server continues on a new stream itself.
    if (view.capture && view.state.phase === 'ready') prepareAmbient(view, view.capture.reopen());
  }

  // Issue #1358 / DET-PAP-357: Feedback or Correct as you go for this conversation.
  async function setAmbientSwitch(view, key, on) {
    const session = await api(ambientApiBase(view), { method: 'PATCH', body: JSON.stringify({ [key]: Boolean(on) }) });
    if (ambientView !== view) return;
    view.state = { ...view.state, feedbackOn: session.feedback_on !== false, revisionOn: session.revision_on !== false };
    renderAmbientWorkspace();
  }

  // Issues #1128, #1149 / DET-PAP-357: Finish asks about what is still open,
  // one question at a time; Finish now passes over the question (or the wait)
  // shown. Returns whether a question is now shown.
  function askAmbientFinish(view, fresh) {
    const skip = fresh ? [] : [...(view.finishSkip || []), view.finishAsk, view.finishWait].filter(Boolean);
    view.finishSkip = skip;
    view.finishWait = null;
    view.finishAsk = PapyrusAmbientWorkspace.finishStep(view.state, { skip });
    if (view.finishAsk) renderAmbientWorkspace();
    return Boolean(view.finishAsk);
  }

  function endAmbientFinish(view) {
    view.finishAsk = null;
    view.finishWait = null;
    view.finishSkip = [];
  }

  // A wait ends once what Finish waited for is over; Finish then goes on.
  function continueAmbientFinish(view) {
    if (ambientView !== view || view.busy || !view.finishWait) return;
    const state = view.state, revision = state.revision || {};
    const over = view.finishWait === 'feedback' ? !state.feedbackRequesting
      : !(revision.correcting && !revision.failed && PapyrusAmbientWorkspace.uncorrected(state) > 0);
    if (over) ambientAction('finish-now');
  }

  async function ambientAction(action) {
    const view = ambientView;
    // Issue #1355: Close (Discard) is never blocked by an action still waiting.
    if (!view || (view.busy && action !== 'discard')) return;
    view.actionError = null;
    let corrections = null;
    if (action === 'finish' || action === 'finish-now') {
      const asking = askAmbientFinish(view, action === 'finish');
      // Issue #1383: feedback on its way is waited for, not asked about.
      const begins = PapyrusAmbientWorkspace.finishBegins(asking ? view.finishAsk : null);
      if (begins === 'ask') return;
      action = begins === 'wait-feedback' ? 'wait-feedback' : 'finish';
    } else if (action === 'finish-accept' || action === 'finish-reject') {
      // Issue #1149: the author decided every open correction at once.
      corrections = action === 'finish-accept' ? 'accept' : 'reject';
      action = 'finish';
    } else if (action === 'wait-correcting') {
      view.finishAsk = null;
      view.finishWait = 'correcting';
      renderAmbientWorkspace();
      return continueAmbientFinish(view);
    }
    const waiting = action === 'wait-feedback';
    if (!waiting) endAmbientFinish(view);
    view.busy = true;
    renderAmbientWorkspace();
    try {
      if (action === 'start' || action === 'resume') {
        view.pauseCause = null;
        if (!view.capture) view.capture = ambientCapture(view);
        // Issue #1302: a pause the server made by itself (it names a reason)
        // means the stream it heard has ended. Resume opens a new one, also
        // while this page has not yet seen that socket close, or never will.
        if (action === 'resume' && view.state.reason) { view.capture.closeSocket(); view.capture.preparing = null; }
        view.capture.collect();
        let state;
        try {
          state = await api(ambientApiBase(view) + '/' + action, { method: 'POST' });
        } catch (error) {
          view.capture.hold(); view.capture.disarm();
          throw error;
        }
        if (ambientView !== view) return; // closed while Start was on its way
        view.state = { ...view.state, phase: state.phase };
        if (view.capture.failed) {
          // Issue #1175: the microphone went away while Start/Resume was on
          // its way; pause with that reason instead of opening another one.
          const paused = await api(ambientApiBase(view) + '/pause', { method: 'POST' }).catch(() => null);
          if (paused && paused.phase) view.state = { ...view.state, phase: paused.phase };
          return;
        }
        try {
          await view.capture.start();
        } catch (error) {
          status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
          await api(ambientApiBase(view) + '/pause', { method: 'POST' }).catch(() => {});
        }
      } else if (action === 'pause') {
        if (view.capture) view.capture.hold();
        await api(ambientApiBase(view) + '/pause', { method: 'POST' });
        if (view.capture) view.capture.disarm();
      } else if (action === 'wait-feedback') {
        // Issue #1149: listening ends as on Finish; the request in flight goes on.
        view.finishAsk = null;
        view.finishWait = 'feedback';
        if (view.capture) await view.capture.stop();
      } else if (action === 'finish' || action === 'keep') {
        if (view.capture) await view.capture.stop();
        const copy = {
          heading: PapyrusAmbientWorkspace.heading(new Date((view.state.startedAt || Date.now() / 1000) * 1000), document.documentElement.lang, t('ambient.heading', { date: '{date}' })),
          segment: t('ambient.segment'),
          continued: t('ambient.segmentContinued'),
          not_transcribed: t('ambient.notTranscribed'),
          // Issue #1107: each feedback item as the workspace shows it; the
          // server inserts it only after checking its elements.
          feedback_html: Object.fromEntries((view.state.items || []).map(item => {
            const holder = document.createElement('div');
            holder.replaceChildren(PapyrusMarkdown.renderMarkdown(document, item.text));
            return [String(item.seq), holder.innerHTML];
          })),
          ...(corrections ? { corrections } : {}),
        };
        const result = await api(ambientApiBase(view) + '/' + action, { method: 'POST', body: JSON.stringify(copy) });
        const documentId = view.documentId;
        closeAmbientView();
        status(result.inserted ? t('ambient.inserted') : t('ambient.empty'));
        if (result.inserted && typeof current !== 'undefined' && current && current.id === documentId && typeof openDoc === 'function') openDoc(documentId);
        return;
      } else if (action === 'correct') {
        // Issue #1128: listening ends as on Finish, so the spoken tail is
        // still transcribed; then the rest is corrected.
        if (view.capture && view.state.phase === 'listening') await view.capture.stop();
        const state = await api(ambientApiBase(view) + '/correct', { method: 'POST' });
        view.state = { ...view.state, phase: state.phase, revision: PapyrusAmbientWorkspace.fromSnapshot(state).revision };
      } else if (action === 'discard') {
        // Issue #1355: Close always closes. A 404 or 409 means nothing is left
        // to discard; any other failure is reported once the dialog is gone.
        if (view.capture) view.capture.close();
        let failure = null;
        try {
          await api(ambientApiBase(view), { method: 'DELETE' });
        } catch (error) {
          if (error?.status !== 404 && error?.status !== 409) failure = error;
        }
        closeAmbientView();
        if (failure) status(t('ambient.failed', { fact: failure.message || String(failure) }), true);
        return;
      }
    } catch (error) {
      if (ambientView !== view) return;
      // Issue #1355: an action for a session that has already ended closes
      // the workspace; any other refusal takes the server's phase.
      const phase = error?.status === 409 ? error.problem?.phase : null;
      if (error?.status === 404 || phase === 'finished' || phase === 'discarded') {
        closeAmbientView();
        status(t('ambient.alreadyEnded'));
        return;
      }
      if (phase) view.state = { ...view.state, phase };
      const fact = error && error.message ? error.message : String(error);
      view.actionError = fact; // shown inside the dialog, not only behind it
      status(t('ambient.failed', { fact }), true);
    } finally {
      if (ambientView === view) { view.busy = false; renderAmbientWorkspace(); continueAmbientFinish(view); }
    }
  }

  async function closeAmbientWorkspace() {
    const view = ambientView;
    if (!view) return;
    if (view.state.turns.length || view.state.items.length) {
      const discard = await appConfirm(t('ambient.discardHelp'), t('ambient.discard'), t('ambient.keepListening'), 'danger-primary', false, t('ambient.discardTitle'));
      if (!discard || ambientView !== view) return;
    }
    await ambientAction('discard');
  }

  // Issue #1100 / DET-PAP-357: the Dialog model. Times use the session clock;
  // a paragraph without speaker labels has no badge.
  function ambientDialogModel(view) {
    const state = view.state, phase = state.phase;
    // Issue #1115: the clock counts on from the session time at which listening
    // began; the server's session time already advances with every turn, so
    // adding the elapsed time to it would count that time twice.
    const elapsed = phase === 'listening' && view.listeningSince ? Math.floor((Date.now() - view.listeningSince) / 1000) * PapyrusAmbientWorkspace.RATE : 0;
    const time = PapyrusAmbientWorkspace.clock(phase === 'listening' && view.listeningSince ? Math.max(state.sessionSample, (view.listeningBase || 0) + elapsed) : state.sessionSample);
    const statusOf = {
      // Issue #1102: until speech recognition is prepared the badge says so.
      ready: view.preparing ? [t('ambient.gettingReady'), 'outline'] : [t('ambient.notRecording'), 'outline'],
      // Issue #1380: Listening only once the stream has said it is ready.
      listening: PapyrusAmbientWorkspace.listeningStatus({ microphoneLive: view.microphoneLive, streamReady: Boolean(view.capture && view.capture.listening) }) === 'listening' ? [t('ambient.listeningBadge', { time }), 'live'] : [t('ambient.gettingReady'), 'outline'],
      paused: !(state.revision && state.revision.correcting) ? [t('ambient.pausedBadge', { time }), 'caution']
        : PapyrusAmbientWorkspace.uncorrected(state) && !state.revision.failed ? [t('ambient.correctingBadge'), 'info'] : [t('ambient.endedBadge'), 'outline'],
      recovered: [t('ambient.recoveredBadge'), 'caution'],
      finishing: [t('ambient.finishing'), 'outline'],
    }[phase] || [phase, 'outline'];
    const notices = [];
    // Issue #1358: measured, not assumed — only a Mac that falls behind sees it.
    // Issue #1380: after Start, until the stream is ready, say that nothing is lost.
    if (phase === 'listening' && view.microphoneLive && !(view.capture && view.capture.listening)) notices.push({ id: 'ambient-getting-ready', title: t('ambient.gettingReadyTitle'), detail: t('ambient.gettingReadyHelp') });
    else if (phase === 'listening' && view.behind) notices.push({ id: 'ambient-behind', title: t('ambient.behindTitle'), detail: t('ambient.behindHelp') });
    // Issue #1371: after a restart the transcript catches up; nothing is lost.
    else if (['listening', 'paused'].includes(phase) && view.catchingUp) notices.push({ id: 'ambient-catching-up', title: t('ambient.catchingUpTitle'), detail: t('ambient.catchingUpHelp') });
    if (phase === 'recovered') notices.push({ id: 'ambient-recovered', title: t('ambient.recoveredTitle'), detail: t('ambient.recoveredHelp') });
    if (state.feedback === 'needs_model' && phase !== 'recovered') notices.push({ id: 'ambient-needs-model', title: t('ambient.needsModelTitle'), detail: t('ambient.needsModelHelp'), action: 'open-settings', actionLabel: t('ambient.openSettings') });
    if (typeof dictationStatus === 'object' && dictationStatus && dictationStatus.model === 'nemotron' && !(state.revisionReady && state.revisionOn !== false) && phase !== 'recovered') {
      notices.push({ id: 'ambient-nemotron-revision', title: t('ambient.nemotronRevisionTitle'), detail: t('ambient.nemotronRevisionDetail'), action: 'open-settings', actionLabel: t('ambient.nemotronRevisionAction') });
    }
    if (view.speakersFiltered && phase !== 'recovered') notices.push({ id: 'ambient-speakers-filtered', title: t('ambient.speakersFilteredTitle'), detail: t('ambient.speakersFilteredHelp') });
    const correcting = Boolean(state.revision && state.revision.correcting) && phase === 'paused';
    // Issue #1131: a pause the author did not choose says why, in plain words.
    const cause = PapyrusAmbientWorkspace.pauseCause(view.pauseCause, state.reason);
    // Issue #1381: no notice for the author's own Pause; the badge says it.
    const paused = phase === 'paused' && !correcting && view.finishWait !== 'feedback' ? PapyrusAmbientWorkspace.pauseNotice(cause) : null;
    if (paused) notices.push({ id: paused.id, title: t(paused.titleKey), detail: t(paused.detailKey) });
    // Issue #1355: a failed action is told inside the dialog, not only behind it.
    if (view.actionError) notices.push({ id: 'ambient-action-error', title: t('ambient.actionFailedTitle'), detail: view.actionError });
    // Issues #1128, #1149: the question Finish asks, or what it waits for.
    const finishNotice = ambientFinishNotice(view, state);
    if (finishNotice) notices.push(finishNotice);
    const left = PapyrusAmbientWorkspace.uncorrected(state);
    if (correcting && state.revision.failed) {
      notices.push({ id: 'ambient-correcting', title: t('ambient.correctFailedTitle'), detail: t('ambient.correctFailedHelp'), action: 'correct', actionLabel: t('ambient.correctAgain') });
    } else if (correcting && left) {
      notices.push({ id: 'ambient-correcting', title: t('ambient.correctingTitle'), detail: t('ambient.correctingLeft', { count: left }) });
    } else if (correcting) {
      notices.push({ id: 'ambient-correcting', title: t('ambient.correctedTitle'), detail: t('ambient.correctedHelp') });
    }
    // Issue #1120: open corrections, reviewed in the transcript.
    let open = 0;
    const revisionOf = turn => {
      if (!turn || (!turn.original && !turn.original_speaker)) return null;
      const segments = turn.original ? PapyrusAmbientWorkspace.revisionSegments(turn.original, turn.text) : [{ kind: 'same', heard: [], words: turn.text.trim().split(/\s+/) }];
      const speaker = turn.original_speaker || null;
      const changes = segments.filter(s => s.kind === 'change').length + (speaker ? 1 : 0);
      if (!changes) return null;
      open += changes;
      return { seq: turn.seq, segments, speaker, showChanges: Boolean(view.showRevisionChanges) };
    };
    // Issue #1135: any turn's words can be edited, except the one still
    // being heard while listening.
    const lastSeq = state.turns.length ? state.turns[state.turns.length - 1].seq : null;
    const editablePhase = ['ready', 'listening', 'paused', 'recovered'].includes(phase);
    const rows = PapyrusAmbientWorkspace.rows(state).map(row => row.gap ? {
      // Issue #1371: a stretch that yielded no text, with Recognise again.
      id: row.id,
      gap: {
        seq: row.gap.seq,
        span: PapyrusAmbientWorkspace.clock(row.gap.start_sample) + '–' + PapyrusAmbientWorkspace.clock(row.gap.end_sample),
        recognising: view.recognisingGap === row.gap.seq,
        // Issue #1381: says when it is being recognised again.
        message: PapyrusAmbientWorkspace.gapDetail({ recognising: view.recognisingGap === row.gap.seq, message: (view.gapMessages || {})[row.gap.seq] || null }, { recognising: t('ambient.recognisingAgain') }) || null,
        possible: ['ready', 'listening', 'paused', 'recovered'].includes(phase),
      },
      notes: [],
    } : ({
      id: row.id,
      seq: row.turn ? row.turn.seq : null,
      // The live turn keeps the button's room (hidden), so no turn moves when the next one arrives.
      editable: Boolean(row.turn) && editablePhase,
      live: Boolean(row.turn) && phase === 'listening' && row.turn.seq === lastSeq,
      editing: Boolean(row.turn) && view.editingTurn === row.turn.seq,
      draft: row.turn && view.editingTurn === row.turn.seq ? view.turnDraft : null,
      segmentBreak: row.segmentBreak, segmentContinued: row.segmentContinued,
      time: row.turn ? PapyrusAmbientWorkspace.clock(row.turn.start_sample) : '',
      label: row.turn ? row.turn.speaker_label : '',
      uncertain: row.turn ? ['Speaker uncertain', 'Overlapping speakers'].includes(row.turn.speaker_label) : false,
      text: row.turn ? row.turn.text.trim() : '',
      revision: revisionOf(row.turn),
      notes: row.notes.map(note => ({ id: 'note-' + note.seq, kind: note.kind, chars: note.chars, eyebrow: note.kind === 'failure' ? t('ambient.feedbackFailed') : t('ambient.feedbackAt', { time: PapyrusAmbientWorkspace.clock(note.anchor) }), text: note.text })),
    }));
    return {
      documentTitle: view.title, phase, busy: view.busy, correcting, diarization: state.diarization, feedbackRequesting: state.feedbackRequesting,
      // Issue #1358: shown only when set up.
      feedbackSwitch: state.feedback === 'ready' ? { on: state.feedbackOn !== false } : null,
      revisionSwitch: state.revisionReady ? { on: state.revisionOn !== false } : null,
      // Issue #1146: a failed save shows in the editing toolbar.
      editError: view.editError || null,
      // Issue #1106: this conversation's feedback instructions.
      instructions: state.instructions, instructionsLimit: 1000,
      // Issue #1126: the microphone's level, and whether it delivers only silence.
      microphoneLive: Boolean(view.microphoneLive), inputLevel: view.inputLevel || 0, silent: Boolean(view.silent && phase === 'listening'),
      statusText: statusOf[0], statusVariant: statusOf[1], notices, rows, hearing: (state.waiting || '').trim(),
      revisions: { open, showChanges: Boolean(view.showRevisionChanges), autoAccept: Boolean(state.revision && state.revision.autoAccept) },
      closeLabel: t('ambient.close'),
      copy: {
        title: t('ambient.title'), forTitle: t('ambient.for', { title: '{title}' }), notRecording: t('ambient.notRecording'),
        timelineLabel: t('ambient.timelineLabel'), conversation: t('ambient.conversation'), feedback: t('ambient.feedback'),
        notTranscribed: t('ambient.notTranscribed'), recogniseAgain: t('ambient.recogniseAgain'),
        readyTitle: t('ambient.readyTitle'), readyHelp: t('ambient.readyHelp'), segment: t('ambient.segment'), segmentContinued: t('ambient.segmentContinued'), hearing: t('ambient.hearing'),
        diarization: t('ambient.diarization'), feedbackSwitch: t('ambient.feedbackSwitch'), revisionSwitch: t('ambient.revisionSwitch'), preparingFeedback: t('ambient.preparingFeedback'), start: t('ambient.start'), pause: t('ambient.pause'), resume: t('ambient.resume'),
        finish: t('ambient.finish'), keep: t('ambient.keep'), discard: t('ambient.discard'),
        acceptRevision: t('ambient.acceptRevision'), rejectRevision: t('ambient.rejectRevision'), cancel: t('ambient.revisionCancel'),
        stopAutoAccept: t('ambient.stopAutoAccept'), autoAccepting: t('ambient.autoAccepting'),
        editTurn: t('ambient.editTurn'), editTurnLabel: t('ambient.editTurnLabel'), editTools: t('ambient.editTools'),
        revisionCorrected: t('ambient.revisionCorrected', { heard: '{heard}', corrected: '{corrected}' }),
        revisionRemoved: t('ambient.revisionRemoved', { heard: '{heard}' }), revisionWas: t('ambient.revisionWas', { speaker: '{speaker}' }),
        revisionsOpen: t('ambient.revisionsOpen', { count: '{count}' }), showChanges: t('ambient.showChanges'), acceptAll: t('ambient.acceptAll'),
        inputLevel: t('ambient.inputLevel'), silentTitle: t('ambient.silentTitle'), silentHelp: t('ambient.silentHelp'),
        instructions: t('ambient.instructions'), instructionsConversation: t('ambient.instructionsConversation'), instructionsHelp: t('ambient.instructionsConversationHelp'),
        instructionsCount: t('ambient.instructionsCount', { count: '{count}', max: '{max}' }), save: t('ambient.instructionsSave'),
      },
    };
  }

  // Issue #1149 / DET-PAP-357: one notice per Finish question, each offering
  // a way to finish anyway.
  function ambientFinishNotice(view, state) {
    const now = { action: 'finish-now', label: t('ambient.finishNow'), variant: 'secondary' };
    if (view.finishWait) {
      return view.finishWait === 'feedback'
        ? { id: 'ambient-finish-waiting', title: t('ambient.waitingFeedbackTitle'), detail: t('ambient.waitingFeedbackHelp'), actions: [now] }
        : { id: 'ambient-finish-waiting', title: t('ambient.waitingCorrectingTitle'), detail: t('ambient.waitingCorrectingHelp'), actions: [now] };
    }
    switch (view.finishAsk) {
      case 'correct': return { id: 'ambient-correct-offer', title: t('ambient.correctOfferTitle'), detail: t('ambient.correctOfferHelp'),
        actions: [{ action: 'correct', label: t('ambient.correctFirst'), variant: 'primary' }, now] };
      case 'correcting': return { id: 'ambient-finish-correcting', title: t('ambient.finishCorrectingTitle'), detail: t('ambient.finishCorrectingHelp'),
        actions: [{ action: 'wait-correcting', label: t('ambient.waitForCorrecting'), variant: 'primary' }, now] };
      case 'review': return { id: 'ambient-finish-review', title: t('ambient.finishReviewTitle', { count: PapyrusAmbientWorkspace.openCorrections(state) }), detail: t('ambient.finishReviewHelp'),
        actions: [{ action: 'review-first', label: t('ambient.reviewFirst'), variant: 'primary' }, { action: 'finish-accept', label: t('ambient.acceptAll'), variant: 'secondary' },
          { action: 'finish-reject', label: t('ambient.rejectAll'), variant: 'secondary' }] };
      default: return null;
    }
  }

  // Issue #1149: Review first goes to the first open correction (its Accept
  // button) instead of finishing.
  function reviewAmbientFirst(view) {
    endAmbientFinish(view);
    renderAmbientWorkspace();
    const first = view.dialog && view.dialog.querySelector('[data-dialog-action="accept-revision"]');
    if (first) { first.scrollIntoView({ block: 'center' }); first.focus(); }
  }

  // Issue #1126 / DET-PAP-357: every capture frame moves the level meter in
  // place; silence is counted only while listening, and the workspace
  // re-renders only when the silent state changes.
  function observeAmbientInput(view, frame, capture) {
    if (ambientView !== view) return;
    view.inputLevel = PapyrusAmbientWorkspace.inputLevel(frame);
    const meter = view.dialog && view.dialog.querySelector('#ambient-level');
    if (meter) {
      meter.hidden = false;
      const lit = Math.ceil(view.inputLevel * 5);
      meter.setAttribute('aria-valuenow', String(Math.round(view.inputLevel * 100)));
      meter.querySelectorAll('.ambient-level__bar').forEach((bar, index) => bar.classList.toggle('ambient-level__bar--lit', index < lit));
    }
    const listening = view.state.phase === 'listening' && capture.collecting;
    if (!listening) {
      view.silence = null;
      if (view.silent) { view.silent = false; renderAmbientWorkspace(); }
      return;
    }
    if (!view.silence) view.silence = PapyrusAmbientWorkspace.silenceTracker();
    const rate = capture.ctx && capture.ctx.sampleRate ? capture.ctx.sampleRate : 16000;
    const change = view.silence.push(frame, (frame.length / rate) * 1000);
    if (change !== null) {
      view.silent = change;
      if (meter) meter.toggleAttribute('data-silent', change);
      renderAmbientWorkspace();
    }
  }

  // Issue #1120 / DET-PAP-357: one decision on one correction. Accepting makes
  // the original agree with the text there; rejecting puts the heard words
  // back. The server publishes the turn, which re-renders the row.
  // Issue #1146: text edited in place; its words are selected, as a field's were.
  function focusAmbientEditor(field) {
    field.focus();
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    range.selectNodeContents(field);
    selection.removeAllRanges();
    selection.addRange(range);
  }

  // Issue #1146 / DET-PAP-357: an edit is saved before its editor closes; a
  // failure keeps the editor and the typed words, and the toolbar says why.
  async function saveAmbientEdit(view, seq, body) {
    view.busy = true;
    view.editError = null;
    renderAmbientWorkspace();
    try {
      const session = await api(ambientApiBase(view) + '/turns/' + encodeURIComponent(seq), { method: 'PATCH', body: JSON.stringify(body) });
      if (ambientView !== view) return false;
      const turn = (session.timeline && session.timeline.turns || []).find(entry => entry.seq === seq);
      if (turn) view.state = PapyrusAmbientWorkspace.apply(view.state, { type: 'turn', turn });
      return true;
    } catch (error) {
      view.editError = t('ambient.failed', { fact: error && error.message ? error.message : String(error) });
      return false;
    } finally {
      if (ambientView === view) view.busy = false;
    }
  }

  async function reviewAmbientRevision(view, dataset, accept) {
    const seq = Number(dataset.turnSeq);
    const turn = view.state.turns.find(entry => entry.seq === seq);
    if (!turn) return;
    let body;
    if (dataset.changeIndex === 'speaker') body = { speaker: accept ? 'accept' : 'reject' };
    else {
      const index = Number(dataset.changeIndex);
      body = accept ? { original: PapyrusAmbientWorkspace.acceptRevision(turn.original, turn.text, index) }
        : { text: PapyrusAmbientWorkspace.rejectRevision(turn.original, turn.text, index) };
    }
    await sendAmbientReview(view, seq, body);
  }

  // Issue #1132 / DET-PAP-358: Accept all settles every open correction on
  // the server at once and keeps accepting new ones until stopped.
  async function setAmbientAutoAccept(view, on) {
    view.editError = null;
    try {
      const session = await api(ambientApiBase(view), { method: 'PATCH', body: JSON.stringify({ auto_accept: Boolean(on) }) });
      if (ambientView !== view) return;
      const fresh = PapyrusAmbientWorkspace.fromSnapshot(session);
      view.state = { ...view.state, turns: fresh.turns, revision: fresh.revision };
      renderAmbientWorkspace();
    } catch (error) {
      status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
    }
  }

  // Issue #1135 / DET-PAP-358: one turn's words in an editor at a time.
  function editAmbientTurn(view, seq) {
    const previous = view.editingTurn;
    // An Edit for the turn already being edited keeps the edit.
    if (seq != null && seq === previous) {
      const field = view.dialog && view.dialog.querySelector('#ambient-turn-edit');
      if (field) field.focus();
      return;
    }
    view.editError = null;
    view.editingTurn = seq;
    view.turnDraft = null;
    renderAmbientWorkspace();
    if (!view.dialog) return;
    // Focus follows: into the editor, or back to the turn's Edit button.
    const target = seq != null ? view.dialog.querySelector('#ambient-turn-edit')
      : previous != null ? view.dialog.querySelector(`[data-dialog-action="edit-turn"][data-turn-seq="${previous}"]`) : null;
    if (target) { if (seq != null) focusAmbientEditor(target); else target.focus(); }
  }

  // Issue #1371 / DET-PAP-357: recognise one stretch marked as not
  // transcribed again; its words take its place, or it says nothing was found.
  async function recogniseAmbientGap(view, seq) {
    if (!Number.isInteger(seq) || view.recognisingGap != null) return;
    view.recognisingGap = seq;
    view.gapMessages = { ...(view.gapMessages || {}), [seq]: null };
    renderAmbientWorkspace();
    try {
      const answer = await api(ambientApiBase(view) + '/gaps/' + encodeURIComponent(seq) + '/recognise', { method: 'POST' });
      if (ambientView !== view) return;
      // Issue #1381: finished without an error, the stretch's mark is gone
      // (its gap_removed event), whether or not it held words.
      void answer;
    } catch (error) {
      if (ambientView !== view) return;
      view.gapMessages = { ...view.gapMessages, [seq]: String((error && error.message) || error) };
    } finally {
      if (ambientView === view) { view.recognisingGap = null; renderAmbientWorkspace(); }
    }
  }

  async function saveAmbientTurnEdit(view) {
    const field = view.dialog && view.dialog.querySelector('#ambient-turn-edit');
    if (!field || view.busy) return;
    const seq = Number(field.dataset.turnSeq), text = field.innerText.trim();
    if (!text) { field.focus(); return; }
    view.turnDraft = field.innerText;
    const saved = await saveAmbientEdit(view, seq, { edit: text });
    if (ambientView !== view) return;
    if (saved) { view.editingTurn = null; view.turnDraft = null; }
    renderAmbientWorkspace();
    const again = !saved && view.dialog.querySelector('#ambient-turn-edit');
    if (again) again.focus();
  }

  // The turn editor: Enter saves (Shift+Enter keeps a line break), Escape
  // cancels without closing the Dialog.
  function bindAmbientTurnEdit(view) {
    const field = view.dialog && view.dialog.querySelector('#ambient-turn-edit');
    if (!field || field.dataset.bound) return;
    field.dataset.bound = 'true';
    // Issue #1146: as in the document editor, Save waits for a change.
    field.addEventListener('input', () => {
      view.turnDraft = field.innerText;
      const save = view.dialog.querySelector('#ambient-turn-save');
      const text = field.innerText.trim();
      if (save) save.disabled = view.busy || !text || text === field.dataset.original;
    });
    field.addEventListener('keydown', event => {
      if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) { event.preventDefault(); saveAmbientTurnEdit(view); }
      else if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); editAmbientTurn(view, null); }
    });
  }

  async function sendAmbientReview(view, seq, body) {
    try {
      const session = await api(ambientApiBase(view) + '/turns/' + encodeURIComponent(seq), { method: 'PATCH', body: JSON.stringify(body) });
      if (ambientView !== view) return false;
      const turn = (session.timeline && session.timeline.turns || []).find(entry => entry.seq === seq);
      if (turn) view.state = PapyrusAmbientWorkspace.apply(view.state, { type: 'turn', turn });
      renderAmbientWorkspace();
      return true;
    } catch (error) {
      status(t('ambient.failed', { fact: error && error.message ? error.message : String(error) }), true);
      return false;
    }
  }

  function ambientDialogActions(view) {
    return {
      start: () => ambientAction('start'),
      pause: () => ambientAction('pause'),
      resume: () => ambientAction('resume'),
      finish: () => ambientAction('finish'),
      // Issue #1128: correcting the rest before finishing.
      correct: () => ambientAction('correct'),
      'finish-now': () => ambientAction('finish-now'),
      // Issue #1149: the other Finish questions.
      'wait-feedback': () => ambientAction('wait-feedback'),
      'wait-correcting': () => ambientAction('wait-correcting'),
      'review-first': () => reviewAmbientFirst(view),
      'finish-accept': () => ambientAction('finish-accept'),
      'finish-reject': () => ambientAction('finish-reject'),
      keep: () => ambientAction('keep'),
      discard: () => closeAmbientWorkspace(),
      'set-diarization': ({ checked }) => setAmbientDiarization(view, checked),
      'set-feedback': ({ checked }) => setAmbientSwitch(view, 'feedback', checked),
      'set-revision': ({ checked }) => setAmbientSwitch(view, 'revision', checked),
      'save-instructions': () => saveAmbientInstructions(view),
      // Issue #1120: reviewing revisions in the transcript.
      'accept-revision': ({ dataset }) => reviewAmbientRevision(view, dataset, true),
      'reject-revision': ({ dataset }) => reviewAmbientRevision(view, dataset, false),
      'accept-all-revisions': () => setAmbientAutoAccept(view, true),
      'stop-auto-accept': () => setAmbientAutoAccept(view, false),
      // Issue #1135: editing any turn's words.
      'edit-turn': ({ dataset }) => editAmbientTurn(view, Number(dataset.turnSeq)),
      'recognise-gap': ({ dataset }) => recogniseAmbientGap(view, Number(dataset.gapSeq)),
      'cancel-turn-edit': () => editAmbientTurn(view, null),
      'save-turn-edit': () => saveAmbientTurnEdit(view),
      'toggle-revision-changes': ({ checked }) => { view.showRevisionChanges = Boolean(checked); renderAmbientWorkspace(); },
      // REQ-PAP-368 (issue #1191): Settings is a workspace, so the modal steps
      // aside while it is shown and returns when Settings is left. Hiding the
      // modal keeps the session and microphone; only closeAmbientView ends them.
      'open-settings': () => {
        if (!headerHooks.settingsPage) return undefined;
        if (view.dialog?.open) view.dialog.close();
        return headerHooks.settingsPage('ambient', { onLeave: () => { if (ambientView === view && view.dialog && !view.dialog.open) view.dialog.showModal(); } });
      },
      // Escape and the close button ask before discarding.
      cancel: () => closeAmbientWorkspace(),
    };
  }

  function mountAmbientDialog(view) {
    return PapyrusDialogControllers.mount({ Signal, document, id: 'ambient-workspace-dialog', mode: 'application',
      model: ambientDialogModel(view), actions: ambientDialogActions(view) });
  }

  // Issue #1100: the Hearing line is the only place waiting words appear.
  function updateAmbientHearing(view) {
    const line = view.dialog && view.dialog.querySelector('#ambient-hearing bdi');
    // A zero-width space keeps the line's height when nothing is heard (issue #1100).
    if (line) line.textContent = (view.state.waiting || '').trim() || '\u200b';
  }

  // Issue #1100 / DET-PAP-357: the open Dialog is patched, never rebuilt, so
  // the transcript only grows at its end: rows are appended or extended in
  // place by id and never removed or reordered.
  function renderAmbientWorkspace() {
    const view = ambientView;
    if (!view) return;
    if (view.state.phase === 'listening' && !view.listeningSince) { view.listeningSince = Date.now(); view.listeningBase = view.state.sessionSample; }
    if (view.state.phase !== 'listening') view.listeningSince = null;
    const fresh = mountAmbientDialog(view);
    if (!view.dialog) {
      view.dialog = PapyrusDialogControllers.replace(el('ambient-workspace-dialog'), fresh);
      view.dialog.showModal();
      layoutAmbientNotes(view);
      // Issue #1109: a new width reflows the text, so the notes follow it.
      if (typeof ResizeObserver === 'function') {
        view.resize = new ResizeObserver(() => { if (ambientView === view) layoutAmbientNotes(view); });
        view.resize.observe(view.dialog.querySelector('#ambient-timeline'));
      }
      view.tick = setInterval(() => {
        if (ambientView !== view || view.state.phase !== 'listening') return;
        const badge = mountAmbientDialog(view).querySelector('#ambient-status');
        const shown = view.dialog.querySelector('#ambient-status');
        if (shown.outerHTML !== badge.outerHTML) shown.replaceWith(badge);
      }, 1000);
      return;
    }
    const live = view.dialog;
    // Issue #1111: a part is replaced only when it changed, so the buttons are
    // not rebuilt (and do not flicker) with every word that arrives.
    for (const selector of ['#ambient-status', '#ambient-notices', '#ambient-revisions', '.ambient-workspace__controls']) {
      const shown = live.querySelector(selector), next = fresh.querySelector(selector);
      if (shown.outerHTML !== next.outerHTML) shown.replaceWith(next);
    }
    updateAmbientInstructions(view, false);
    // Issue #1126: the level meter is never replaced; it shows with the microphone.
    const meter = live.querySelector('#ambient-level');
    if (meter) meter.hidden = !view.microphoneLive;
    const hearing = live.querySelector('#ambient-hearing');
    hearing.hidden = !view.state.diarization;
    updateAmbientHearing(view);
    const scroll = live.querySelector('#ambient-timeline');
    const follow = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 48;
    const rows = live.querySelector('.timeline__rows');
    // Issue #1371: a row goes where the model has it — at the end while
    // listening, in its place in time for words recognised again — and a
    // row the model no longer has (a gap recognised again) goes away.
    const wanted = new Set();
    let previous = null;
    for (const row of Array.from(fresh.querySelectorAll('.timeline__rows > .timeline__row'))) {
      const id = row.getAttribute('data-timeline-row-id');
      wanted.add(id);
      const shown = rows.querySelector(`:scope > [data-timeline-row-id="${CSS.escape(id)}"]`);
      if (!shown) {
        if (previous) previous.after(row); else rows.prepend(row);
        previous = row;
        continue;
      }
      previous = shown;
      if (shown.innerHTML !== row.innerHTML) {
        // Issue #1146: an editor being typed in is never replaced; only its
        // toolbar follows (busy, a failure).
        const editor = shown.querySelector('#ambient-turn-edit');
        const next = editor && row.querySelector('#' + editor.id);
        if (next && next.dataset.turnSeq === editor.dataset.turnSeq && next.dataset.changeIndex === editor.dataset.changeIndex) {
          const bar = shown.querySelector('#ambient-edit-toolbar'), fresh = row.querySelector('#ambient-edit-toolbar');
          if (bar && fresh && bar.outerHTML !== fresh.outerHTML) bar.replaceWith(fresh);
        } else { shown.replaceWith(row); previous = row; }
      }
    }
    for (const shown of Array.from(rows.children)) {
      if (!wanted.has(shown.getAttribute('data-timeline-row-id'))) shown.remove();
    }
    layoutAmbientNotes(view);
    bindAmbientTurnEdit(view);
    const any = rows.children.length > 0;
    live.querySelector('#ambient-timeline .list-empty').hidden = any;
    live.querySelector('#ambient-timeline .timeline').hidden = !any;
    if (follow) scroll.scrollTop = scroll.scrollHeight;
  }

  // Issue #1109 / DET-PAP-357: conversation and feedback on one time axis.
  // Each note starts beside its marker in the transcript, or below the note
  // before it; a row that follows a placed note starts no higher than it.
  // Computed from natural heights, so earlier content never moves when later
  // content arrives. In one column the notes stay in flow below their turn.
  function layoutAmbientNotes(view) {
    const live = view.dialog;
    const container = live && live.querySelector('.timeline__rows');
    if (!container) return;
    const rows = Array.from(container.children);
    const notes = Array.from(container.querySelectorAll('[data-ambient-note]'));
    for (const row of rows) row.style.removeProperty('margin-block-start');
    for (const note of notes) note.style.removeProperty('inset-block-start');
    container.style.removeProperty('min-block-size');
    const columns = rows.length ? getComputedStyle(rows[0]).gridTemplateColumns.split(' ').filter(Boolean).length : 0;
    if (columns < 2 || !notes.length) {
      for (const note of notes) note.classList.remove('ambient-note--placed');
      return;
    }
    // Measure first, with every note out of the flow (the rows' natural
    // heights) and at its cell's width, then place.
    for (const note of notes) note.classList.add('ambient-note--placed');
    const gap = parseFloat(getComputedStyle(container).rowGap) || 0;
    const origin = container.getBoundingClientRect().top;
    const measured = rows.map(row => {
      const top = row.getBoundingClientRect().top - origin;
      const own = Array.from(row.querySelectorAll('[data-ambient-note]')).map(note => {
        const marker = row.querySelector(`[data-ambient-marker="${CSS.escape(note.dataset.ambientNote)}"]`);
        return { note, offset: marker ? marker.getBoundingClientRect().top - origin - top : 0, height: note.getBoundingClientRect().height };
      });
      return { row, top, own };
    });
    let shift = 0, lastTop = -Infinity, lastBottom = -Infinity;
    for (const { row, top: natural, own } of measured) {
      const placed = natural + shift;
      const margin = Math.max(0, lastTop - placed);
      if (margin > 0) { row.style.marginBlockStart = margin + 'px'; shift += margin; }
      const top = placed + margin;
      for (const { note, offset, height } of own) {
        const noteTop = Math.max(top + offset, lastBottom + gap);
        note.style.insetBlockStart = (noteTop - top) + 'px';
        lastTop = noteTop;
        lastBottom = noteTop + height;
      }
    }
    if (lastBottom > container.getBoundingClientRect().height) container.style.minBlockSize = lastBottom + 'px';
  }

  // On opening a document, an unfinished conversation is offered again.
  async function offerRecoveredAmbient(documentId) {
    if (!ambientListeningAdmitted || ambientView) return;
    let found;
    try { found = await api('/documents/' + encodeURIComponent(documentId) + '/ambient-sessions/current'); }
    catch (_) { return; }
    if (found && found.session && found.session.phase === 'recovered' && current && current.id === documentId && !ambientView) {
      await openAmbientWorkspace();
    }
  }

  chatHooks.openAmbient = openAmbientWorkspace;
