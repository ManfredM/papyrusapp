/// GET /api/dictation — the speech-model lifecycle status (DET-PAP-151,
/// REQ-PAP-168). A pure rendering of the acquirer's state: the phase as one
/// token with its per-phase facts, plus `can_dictate`, the single bit the
/// microphone's visibility follows. Authenticated like every /api resource;
/// the composer renders none of this, ever.
async fn dictation_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let status = crate::speech::acquire::snapshot_of(&state.speech);
    let mut payload = crate::speech::status_payload(&status, state.speech_engine.is_warm());
    if status.serving.is_some() && payload["can_dictate"] == false {
        if let Some(fact) = state.speech_engine.failure() {
            payload["state"] = "failed".into();
            payload["fact"] = fact.into();
        }
    }
    // Issue #1380 / DET-PAP-151: the listening button's only readiness bit.
    let can_dictate = payload["can_dictate"] == true;
    payload["can_listen"] = listening_ready(
        can_dictate,
        crate::http::ambient::scripted_listening(),
        scripted_listening_held(),
    )
    .into();
    // Issue #2159 / REQ-PAP-164 / SYS-PAP-087: selected speech model and catalogue.
    payload["model"] = crate::speech::selected_model(&state.identities.ui_preferences)
        .as_str()
        .into();
    payload["available_models"] = crate::speech::available_models_payload();
    Json(payload)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetDictationModelRequest {
    model: String,
}

fn speech_model_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message.into() })),
    )
        .into_response()
}

/// PUT /api/dictation/model — switch the active speech-recognition model
/// between Voxtral and NVIDIA Nemotron 3.5 ASR (REQ-PAP-164 / SYS-PAP-087).
async fn set_dictation_model(
    State(state): State<AppState>,
    Json(body): Json<SetDictationModelRequest>,
) -> Response {
    let Ok(kind) = crate::speech::SpeechModelKind::parse(body.model.trim()) else {
        return speech_model_error(
            StatusCode::BAD_REQUEST,
            "invalid_speech_model",
            "Unknown speech recognition model.",
        );
    };
    if kind == crate::speech::SpeechModelKind::Nemotron && !crate::speech::nemotron_supported() {
        return speech_model_error(
            StatusCode::BAD_REQUEST,
            "unsupported_speech_model",
            "Nemotron speech recognition is supported on Apple Silicon Mac builds.",
        );
    }
    if state.speech_engine.is_busy() {
        return speech_model_error(
            StatusCode::CONFLICT,
            "speech_busy",
            "Stop dictation or ambient listening before switching the speech model.",
        );
    }

    let current_status = crate::speech::acquire::snapshot_of(&state.speech);
    let current_model = crate::speech::selected_model(&state.identities.ui_preferences);
    if kind == current_model
        && !matches!(
            current_status.phase,
            crate::speech::acquire::SpeechPhase::Failed { .. }
        )
    {
        return dictation_status(State(state)).await.into_response();
    }

    if let Err(err) = state
        .identities
        .ui_preferences
        .set(crate::speech::MODEL_PREFERENCE_KEY, Some(kind.as_str().to_string()))
    {
        return speech_model_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "speech_preference_failed",
            format!("Could not save speech model preference: {err}"),
        );
    }

    let generation = state.speech_engine.begin_switch();
    state.speech_engine.invalidate_warm();

    let enabled = !matches!(
        current_status.phase,
        crate::speech::acquire::SpeechPhase::Off
    ) && crate::platform::dictation_available();
    if !enabled {
        if let Ok(mut guard) = state.speech.write() {
            guard.phase = crate::speech::acquire::SpeechPhase::Off;
            guard.serving = None;
        }
        return dictation_status(State(state)).await.into_response();
    }

    let data_dir = state.identities.data_dir().to_path_buf();
    let hub_cache = crate::speech::hub_cache_dir();
    let pin = crate::speech::acquire::pin_for_model(kind);
    let serving = crate::speech::acquire::currently_servable(&pin, &hub_cache, &data_dir);
    if let Ok(mut guard) = state.speech.write() {
        guard.phase = match &pin {
            Ok(pin) => crate::speech::acquire::SpeechPhase::Preparing {
                done_bytes: 0,
                total_bytes: pin.total_bytes,
            },
            Err(fact) => crate::speech::acquire::SpeechPhase::Failed { fact: fact.clone() },
        };
        guard.serving = serving;
    }

    let speech_state = state.speech.clone();
    let engine = state.speech_engine.clone();
    tokio::spawn(async move {
        engine.unload().await;
        if !engine.is_current_switch(generation) {
            return;
        }
        crate::speech::acquire::acquire_once_for(
            true,
            kind,
            data_dir,
            hub_cache,
            crate::speech::acquire::endpoint_from_env(),
            speech_state.clone(),
        )
        .await;
        if !engine.is_current_switch(generation) {
            return;
        }
        let status = crate::speech::acquire::snapshot_of(&speech_state);
        if let Some(serving) = status.serving {
            let warm_result = engine.warm(serving).await;
            if !engine.is_current_switch(generation) {
                return;
            }
            if let Err(fact) = warm_result {
                if let Ok(mut guard) = speech_state.write() {
                    guard.phase = crate::speech::acquire::SpeechPhase::Failed { fact };
                    guard.serving = None;
                }
            }
        }
    });

    dictation_status(State(state)).await.into_response()
}

/// Issue #1380 / DET-PAP-151: whether an ambient listening stream could open
/// right now. It opens on the same loaded engine as dictation, so it is
/// `can_dictate`; scripted listening (debug builds only) is ready unless a
/// test holds it back.
fn listening_ready(can_dictate: bool, scripted: bool, held: bool) -> bool {
    if scripted {
        !held
    } else {
        can_dictate
    }
}

/// ST-PAP-342: debug builds hold scripted listening back while the file named
/// by `PAPYRUS_AMBIENT_TEST_SPEECH_HOLD` exists. Release builds never read it.
fn scripted_listening_held() -> bool {
    cfg!(debug_assertions)
        && std::env::var_os("PAPYRUS_AMBIENT_TEST_SPEECH_HOLD")
            .is_some_and(|path| std::path::Path::new(&path).exists())
}

/// POST /api/dictation/ticket — mint the single-use ticket that admits one
/// WebSocket upgrade (DET-PAP-154, DD-116). Bearer-authenticated like every
/// /api route; the ticket never travels in a URL.
async fn mint_dictation_ticket(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "ticket": state.dictation_tickets.mint() }))
}

/// The dictation stream (DET-PAP-154, REQ-PAP-165). The upgrade passes the
/// Host and Origin layers like every route; admission is the single-use
/// ticket presented as the FIRST message — a browser WebSocket cannot send
/// the Authorization header, and a URL must never carry a credential.
async fn dictation_stream(
    State(state): State<AppState>,
    upgrade: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| dictation_socket(socket, state))
}

/// The first frame must arrive promptly or the socket is not a dictation.
const DICTATION_FIRST_FRAME_WINDOW: std::time::Duration = std::time::Duration::from_secs(3);
/// One binary frame is at most ~250 ms of f32 mono at the DECLARED capture
/// rate — a device-rate capture (Firefox at 48 kHz) sends larger frames for
/// the same duration, so the bound follows the rate, floored at 16 KiB.
/// (250 ms of f32 mono at R Hz is exactly R bytes.)
fn dictation_max_frame_bytes(rate: u32) -> usize {
    (rate as usize).max(16 * 1024)
}

#[derive(serde::Deserialize)]
struct DictationHello {
    ticket: String,
    #[serde(default)]
    listening_mode: bool,
    /// REQ-PAP-363 (issue #1092): feed this ambient listening session.
    #[serde(default)]
    ambient_session: Option<String>,
    #[serde(default = "default_capture_rate")]
    rate: u32,
}

fn default_capture_rate() -> u32 {
    crate::llm::speech::TARGET_RATE
}

#[derive(serde::Deserialize)]
struct DictationControl {
    #[serde(default)]
    stop: bool,
}

/// Validate one binary frame's sequence against the next expected one.
fn frame_sequence(bytes: &[u8], rate: u32, expected: &mut u32) -> Result<u32, &'static str> {
    if bytes.len() < 8
        || bytes.len() > dictation_max_frame_bytes(rate) + 4
        || !(bytes.len() - 4).is_multiple_of(4)
    {
        return Err("malformed audio frame");
    }
    let sequence = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    if sequence != *expected {
        return Err("malformed audio frame");
    }
    *expected = expected.checked_add(1).ok_or("malformed audio frame")?;
    Ok(sequence)
}

/// A validated frame's captured samples.
fn frame_samples(bytes: &[u8]) -> Vec<f32> {
    bytes[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

async fn send_failure(socket: &mut axum::extract::ws::WebSocket, fact: &str) {
    use axum::extract::ws::Message;
    let _ = socket
        .send(Message::Text(
            serde_json::json!({ "error": fact }).to_string().into(),
        ))
        .await;
    let _ = socket.send(Message::Close(None)).await;
}

/// Issue #1371 / DET-PAP-357: an ambient connection. Every accepted frame
/// is stored in the session's audio log (REQ-PAP-165's ambient exception)
/// and acknowledged at once, so neither a restart nor a slow Mac fills the
/// page's backlog; the recogniser works through the log and its text comes
/// back here. Stop, or a closed socket, lets it finish the rest first.
async fn ambient_socket(
    mut socket: axum::extract::ws::WebSocket,
    state: AppState,
    rate: u32,
    mut adapter: crate::llm::speech::RateAdapter,
    session: crate::llm::speech::DictationSession,
    stream: crate::ambient::registry::Stream,
    style: crate::llm::speech::ListeningStyle,
) {
    use crate::http::ambient_recognition::{Heard, Order, Recogniser};
    use axum::extract::ws::Message;
    let live = stream.live().clone();
    let (orders, order_rx) = tokio::sync::mpsc::unbounded_channel();
    let (heard_tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (gap_tx, gap_rx) = tokio::sync::mpsc::unbounded_channel();
    live.set_gap_requests(Some(gap_tx));
    let recogniser = tokio::spawn(
        Recogniser::new(
            std::sync::Arc::new(state),
            crate::http::ambient_recognition::Target::Ambient(live.clone()),
            session,
            Some(style),
        )
        .run(order_rx, gap_rx, heard_tx),
    );
    let mut expected_sequence = 0u32;
    let mut stopping = false;
    let mut open = true;
    let failure: Option<String> = loop {
        tokio::select! {
            said = heard.recv() => match said {
                Some(Heard::Text(text)) => {
                    let frame = serde_json::json!({ "text": text }).to_string();
                    if open && socket.send(Message::Text(frame.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Heard::Behind(seconds)) => {
                    let frame = serde_json::json!({ "behind": seconds }).to_string();
                    if open && socket.send(Message::Text(frame.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Heard::Done(tail)) => {
                    if open && stopping {
                        let frame = serde_json::json!({ "done": true, "text": tail }).to_string();
                        let _ = socket.send(Message::Text(frame.into())).await;
                        let _ = socket.send(Message::Close(None)).await;
                    }
                    break None;
                }
                Some(Heard::Failed(fact)) => break Some(fact),
                None => break None,
            },
            message = socket.recv(), if open && !stopping => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    let sequence = match frame_sequence(&bytes, rate, &mut expected_sequence) {
                        Ok(sequence) => sequence,
                        Err(fact) => break Some(fact.to_owned()),
                    };
                    let pcm = match adapter.push(&frame_samples(&bytes)) {
                        Ok(pcm) => pcm,
                        Err(fact) => break Some(fact),
                    };
                    // REQ-PAP-363: audio produced while paused is never kept.
                    if !pcm.is_empty() {
                        match live.accept_audio(&pcm) {
                            Ok(true) => {
                                let _ = orders.send(Order::Stored);
                            }
                            Ok(false) => {}
                            Err(fact) => break Some(fact),
                        }
                    }
                    let ack = serde_json::json!({ "ack": sequence }).to_string();
                    if socket.send(Message::Text(ack.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if !serde_json::from_str::<DictationControl>(text.as_str()).is_ok_and(|c| c.stop) {
                        continue;
                    }
                    // Issue #1131: a stream the page stopped pauses without a cause.
                    stream.stopped();
                    match adapter.flush() {
                        Ok(tail) if !tail.is_empty() => match live.accept_audio(&tail) {
                            Ok(true) => {
                                let _ = orders.send(Order::Stored);
                            }
                            Ok(false) => {}
                            Err(fact) => break Some(fact),
                        },
                        Ok(_) => {}
                        Err(fact) => break Some(fact),
                    }
                    stopping = true;
                    let _ = orders.send(Order::Stop);
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    open = false;
                    let _ = orders.send(Order::Stop);
                }
                Some(Ok(_)) => {}
            },
        }
    };
    let _ = orders.send(Order::Stop);
    let _ = recogniser.await;
    live.set_gap_requests(None);
    if let Some(fact) = failure {
        // Issue #1097: an ambient session records why its stream ended.
        stream.failed(&fact);
        if open {
            send_failure(&mut socket, &fact).await;
        }
    }
}

/// The per-session bridge: admit by ticket, open the one session, feed
/// arriving PCM through the rate adapter into the stream, return committed
/// text frames in order, finish on stop. Dictation audio bytes live only in
/// this function's locals — nothing here writes, logs, or forwards them
/// (REQ-PAP-165); an ambient session's audio goes to its own log
/// (`ambient_socket`, issue #1371).
async fn dictation_socket(mut socket: axum::extract::ws::WebSocket, state: AppState) {
    use axum::extract::ws::{CloseFrame, Message};
    use futures::SinkExt;

    async fn refuse(socket: &mut axum::extract::ws::WebSocket) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                // 1008: policy violation — uniformly, whatever was wrong
                // with the admission, so a probe learns nothing.
                code: 1008,
                reason: "refused".into(),
            })))
            .await;
    }
    async fn fail(socket: &mut axum::extract::ws::WebSocket, fact: &str) {
        let _ = socket
            .send(Message::Text(
                serde_json::json!({ "error": fact }).to_string().into(),
            ))
            .await;
        let _ = socket.send(Message::Close(None)).await;
    }
    async fn fail_session(
        socket: &mut axum::extract::ws::WebSocket,
        session: crate::llm::speech::DictationSession,
        ambient: Option<&crate::ambient::registry::Stream>,
        fact: &str,
    ) {
        // Issue #1097: an ambient session records why its stream ended.
        if let Some(stream) = ambient {
            stream.failed(fact);
        }
        // REQ-PAP-164 / DET-PAP-152: the error frame makes a retained browser
        // restart actionable. Release the obsolete admission first so that
        // restart cannot race this handler's final socket writes and receive
        // Busy from a session that has already failed.
        drop(session);
        fail(socket, fact).await;
    }

    // 1. Admission: the first message, within the window, must be a text
    //    frame presenting a fresh ticket. Nothing else is read before it.
    let first = tokio::time::timeout(DICTATION_FIRST_FRAME_WINDOW, socket.recv()).await;
    let hello: DictationHello = match first {
        Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str(text.as_str()) {
            Ok(hello) => hello,
            Err(_) => return refuse(&mut socket).await,
        },
        _ => return refuse(&mut socket).await,
    };
    if !state.dictation_tickets.consume(&hello.ticket) {
        return refuse(&mut socket).await;
    }

    // REQ-PAP-363 / DET-PAP-357: an ambient session is always speaker-aware,
    // and only a listening session may be fed.
    let ambient = match hello.ambient_session.as_deref() {
        None => None,
        Some(id) => match state
            .identities
            .ambient
            .by_id(id)
            .map(|live| live.begin_stream())
        {
            Some(Ok(stream)) => Some(stream),
            Some(Err(fact)) => return fail(&mut socket, fact).await,
            None => return refuse(&mut socket).await,
        },
    };
    // Issue #1102: the stream opens when the workspace opens, so the pinned
    // speaker model is verified (and fetched once) here rather than at Start.
    if let Some(stream) = &ambient {
        if stream.live().read(|core| core.diarization)
            && state.speech_engine.prepares_listening()
            && !crate::http::ambient::scripted_listening()
        {
            if let Err(fact) = crate::speech::listening::prepare().await {
                return fail(&mut socket, &fact).await;
            }
        }
    }
    // 2. The one session, against whatever the lifecycle says may serve.
    let serving = crate::speech::acquire::snapshot_of(&state.speech).serving;
    // REQ-PAP-164 / DET-PAP-155: a canceled opening must release admission
    // even while the worker is being reloaded. Its abandoned reply is retired
    // by the supervisor; it can never become a new recording by itself.
    use crate::llm::speech::ListeningStyle;
    // Issue #1098: an ambient session without speaker labels listens unlabelled.
    let style_of = |stream: &crate::ambient::registry::Stream| {
        if stream.live().read(|core| core.diarization) {
            ListeningStyle::Attributed
        } else {
            ListeningStyle::Unlabelled
        }
    };
    let ambient_style = ambient.as_ref().map(style_of);
    let style = ambient_style.or(hello.listening_mode.then_some(ListeningStyle::Attributed));
    let opening: std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<
                        crate::llm::speech::DictationSession,
                        crate::llm::speech::SpeechError,
                    >,
                > + Send
                + '_,
        >,
    > = match ambient_style.and_then(|style| {
        crate::http::ambient_recognition::scripted_session(
            &state,
            style,
            crate::http::ambient_recognition::Opening::First,
        )
    }) {
        Some(session) => Box::pin(std::future::ready(session)),
        None => Box::pin(state.speech_engine.start_session_mode(serving, style)),
    };
    tokio::pin!(opening);
    let session = loop {
        tokio::select! {
            biased;
            result = &mut opening => break match result {
                Ok(session) => session,
                Err(error) => return fail(&mut socket, &error.to_string()).await,
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Text(text))) if serde_json::from_str::<DictationControl>(&text).is_ok_and(|control| control.stop) => {
                    let _ = socket.send(Message::Text(serde_json::json!({"done": true, "text": ""}).to_string().into())).await;
                    let _ = socket.send(Message::Close(None)).await;
                    return;
                },
                Some(Ok(Message::Close(_))) => { let _ = socket.close().await; return; },
                Some(Err(_)) | None => return,
                _ => return fail(&mut socket, "audio arrived before the speech session was ready").await,
            },
        }
    };
    let adapter = match crate::llm::speech::RateAdapter::new(hello.rate) {
        Ok(adapter) => adapter,
        Err(fact) => return fail_session(&mut socket, session, ambient.as_ref(), &fact).await,
    };
    // The session is genuinely open — engine admitted, model loaded, adapter
    // ready. Say so NOW and not at the press: opening the first session loads
    // the checkpoint, and a listening claim before this point would be false
    // (DET-PAP-155's three-state control hangs off this frame). The page does
    // not produce audio frames until this acknowledgement, so opening cannot
    // accumulate an unbounded backlog.
    if socket
        .send(Message::Text(
            serde_json::json!({ "listening": true }).to_string().into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    // Issue #1371: an ambient session keeps its audio and recognises it
    // apart from capture.
    if let (Some(stream), Some(style)) = (ambient, ambient_style) {
        return ambient_socket(socket, state.clone(), hello.rate, adapter, session, stream, style).await;
    }

    // 3. Issue #1371 / DET-PAP-154: audio in, held in memory and
    // acknowledged on arrival; the recogniser's committed text out, in
    // order, until stop or disconnect.
    dictation_listen(socket, state.clone(), hello.rate, adapter, session, style).await
}

/// Issue #1371 / DET-PAP-154: a composer dictation on the shared recogniser.
/// Its audio lives only in this connection's memory (REQ-PAP-165); a failure
/// or a stuck stream restarts recognition from the last committed words.
async fn dictation_listen(
    mut socket: axum::extract::ws::WebSocket,
    state: AppState,
    rate: u32,
    mut adapter: crate::llm::speech::RateAdapter,
    session: crate::llm::speech::DictationSession,
    style: Option<crate::llm::speech::ListeningStyle>,
) {
    use crate::http::ambient_recognition::{Heard, Order, Recogniser, Target};
    use axum::extract::ws::Message;
    let audio = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (orders, order_rx) = tokio::sync::mpsc::unbounded_channel();
    let (heard_tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (_no_gaps, gap_rx) = tokio::sync::mpsc::unbounded_channel();
    let recogniser = tokio::spawn(
        Recogniser::new(
            std::sync::Arc::new(state),
            Target::Dictation(audio.clone()),
            session,
            style,
        )
        .run(order_rx, gap_rx, heard_tx),
    );
    let mut expected_sequence = 0u32;
    let mut stopping = false;
    let mut open = true;
    let failure: Option<String> = loop {
        tokio::select! {
            said = heard.recv() => match said {
                Some(Heard::Text(text)) => {
                    let frame = serde_json::json!({ "text": text }).to_string();
                    if open && socket.send(Message::Text(frame.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Heard::Behind(seconds)) => {
                    let frame = serde_json::json!({ "behind": seconds }).to_string();
                    if open && socket.send(Message::Text(frame.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Heard::Done(tail)) => {
                    if open && stopping {
                        let frame = serde_json::json!({ "done": true, "text": tail }).to_string();
                        let _ = socket.send(Message::Text(frame.into())).await;
                        let _ = socket.send(Message::Close(None)).await;
                    }
                    break None;
                }
                Some(Heard::Failed(fact)) => break Some(fact),
                None => break None,
            },
            message = socket.recv(), if open && !stopping => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    let sequence = match frame_sequence(&bytes, rate, &mut expected_sequence) {
                        Ok(sequence) => sequence,
                        Err(fact) => break Some(fact.to_owned()),
                    };
                    match adapter.push(&frame_samples(&bytes)) {
                        Ok(pcm) if !pcm.is_empty() => {
                            audio.lock().expect("dictation audio").extend_from_slice(&pcm);
                            let _ = orders.send(Order::Stored);
                        }
                        Ok(_) => {}
                        Err(fact) => break Some(fact),
                    }
                    let ack = serde_json::json!({ "ack": sequence }).to_string();
                    if socket.send(Message::Text(ack.into())).await.is_err() {
                        open = false;
                        let _ = orders.send(Order::Stop);
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if !serde_json::from_str::<DictationControl>(text.as_str()).is_ok_and(|c| c.stop) {
                        continue;
                    }
                    // 4. Stop: drain the adapter; the recogniser finishes the rest.
                    match adapter.flush() {
                        Ok(tail) if !tail.is_empty() => {
                            audio.lock().expect("dictation audio").extend_from_slice(&tail);
                            let _ = orders.send(Order::Stored);
                        }
                        Ok(_) => {}
                        Err(fact) => break Some(fact),
                    }
                    stopping = true;
                    let _ = orders.send(Order::Stop);
                }
                // A vanished client: the recogniser finishes and discards.
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    open = false;
                    let _ = orders.send(Order::Stop);
                }
                Some(Ok(_)) => {}
            },
        }
    };
    let _ = orders.send(Order::Stop);
    let _ = recogniser.await;
    if let Some(fact) = failure {
        if open {
            send_failure(&mut socket, &fact).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::listening_ready;

    #[test]
    fn ut_pap_843_can_listen() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-843
        // COUNTEREXAMPLE: the production bit reports listening ready while the
        // speech model is still loading (can_dictate false), or a test cannot
        // hold scripted listening back (issue #1380).
        for held in [false, true] {
            assert!(!listening_ready(false, false, held), "loading engine, held={held}");
            assert!(listening_ready(true, false, held), "loaded engine, held={held}");
        }
        for can_dictate in [false, true] {
            assert!(listening_ready(can_dictate, true, false), "scripted, no hold, can_dictate={can_dictate}");
            assert!(!listening_ready(can_dictate, true, true), "scripted, held, can_dictate={can_dictate}");
        }
    }
}
