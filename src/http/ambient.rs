//! REQ-PAP-363/364 / SYS-PAP-214 (issue #1092): translation only; settings and
//! sessions stay owned by `crate::ambient`.
use crate::ambient::feedback;
use crate::ambient::registry::{Live, OpenError};
use crate::ambient::session::Action;
use crate::ambient::settings::{self, SettingsPatch};
use crate::api::{ApiError, AppState};
use crate::http::document_scope::DocumentState;
use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::Arc;

async fn read(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let runtime = state.identities.current();
    settings::snapshot(
        &runtime.profile_dir,
        &state.identities.ui_preferences,
        &state.models,
    )
    .map(Json)
    .map_err(ApiError::BadRequest)
}

fn admitted() -> Result<(), ApiError> {
    if crate::ambient::admitted() {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "Ambient listening is available only in Papyrus Dev".into(),
        ))
    }
}

async fn update(
    State(state): State<AppState>,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    admitted()?;
    let runtime = state.identities.current();
    let store = &state.identities.ui_preferences;
    settings::update(&runtime.profile_dir, store, &state.models, patch)
        .map_err(ApiError::BadRequest)?;
    read(State(state)).await
}

fn conflict(message: String, phase: Option<crate::ambient::session::Phase>) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": message, "phase": phase })),
    )
        .into_response()
}

/// The session projection plus whether feedback can run at all.
fn projection(state: &AppState, live: &Live) -> Value {
    let mut value = live.snapshot();
    let profile_dir = state.identity_runtime().profile_dir.clone();
    let ready = settings::read(&profile_dir, &state.identities.ui_preferences)
        .ok()
        .and_then(|s| s.model)
        .is_some_and(|m| settings::concrete_available(&state.models, &m));
    value["feedback"] = if ready { "ready" } else { "needs_model" }.into();
    value["revision_ready"] = revision_ready(state).into();
    value
}

/// Issue #1128: background revision is on with a usable model.
fn revision_ready(state: &AppState) -> bool {
    let profile_dir = state.identity_runtime().profile_dir.clone();
    settings::read(&profile_dir, &state.identities.ui_preferences)
        .ok()
        .filter(|s| s.revision_enabled)
        .and_then(|s| s.revision_model)
        .is_some_and(|m| settings::concrete_available(&state.models, &m))
}

/// REQ-PAP-364: every change re-evaluates the feedback trigger against the
/// current Settings, so a changed timing applies from the next evaluation.
fn install_feedback(
    state: &AppState,
    live: &Arc<Live>,
    title: String,
    profile_dir: &std::path::Path,
    document_id: &str,
) {
    let mut hook = live.on_change.lock().expect("ambient hook");
    if hook.is_some() {
        return;
    }
    let identities = state.identities.clone();
    let profile_dir_owned = profile_dir.to_path_buf();
    let context = Arc::new(feedback::Context {
        models: state.models.clone(),
        settings: Arc::new(move || settings::read(&profile_dir_owned, &identities.ui_preferences)),
        title,
        recent_samples: feedback::recent_samples(),
        revise_after_samples: crate::ambient::revision::revise_after_samples(),
        shield: state
            .models
            .privacy_shield_dir()
            .map(|_| feedback::ShieldScope {
                profile_dir: profile_dir.to_path_buf(),
                document_id: document_id.to_string(),
            }),
    });
    *hook = Some(Arc::new(move |live: &Arc<Live>| {
        feedback::evaluate(live, &context, false)
    }));
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn open_session(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    admitted()?;
    let runtime = state.identity_runtime();
    let document = runtime.store.read(&id)?;
    // Issue #1098: a new session starts from the Settings default.
    // Issue #1106: and from the Settings feedback instructions.
    let defaults = settings::read(&runtime.profile_dir, &state.identities.ui_preferences)
        .map_err(ApiError::BadRequest)?;
    let live = match state.identities.ambient.open(
        &runtime.fingerprint,
        &runtime.profile_dir,
        &id,
        now(),
        defaults.diarization,
        defaults.instructions,
    ) {
        Ok(live) => live,
        Err(OpenError::Busy { .. }) => {
            return Ok(conflict(
                "Ambient listening is already running for another document".into(),
                None,
            ))
        }
        Err(OpenError::Invalid(message)) => return Err(ApiError::BadRequest(message)),
    };
    install_feedback(
        &state,
        &live,
        document.meta.title,
        &runtime.profile_dir,
        &id,
    );
    Ok(Json(projection(&state, &live)).into_response())
}

async fn current_session(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let runtime = state.identity_runtime();
    let live = state
        .identities
        .ambient
        .current(&runtime.fingerprint, &runtime.profile_dir, &id)
        .map_err(ApiError::BadRequest)?;
    Ok(Json(
        json!({ "session": live.map(|l| projection(&state, &l)) }),
    ))
}

fn session_of(state: &AppState, id: &str, sid: &str) -> Result<Arc<Live>, ApiError> {
    let runtime = state.identity_runtime();
    state
        .identities
        .ambient
        .by_id(sid)
        .filter(|l| l.document_id() == id && l.fingerprint == runtime.fingerprint)
        .ok_or(ApiError::Store(crate::store::StoreError::NotFound))
}

async fn session_action(
    DocumentState(state): DocumentState,
    Path((id, sid, action)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    admitted()?;
    if action == "correct" {
        return correct_session(&state, &id, &sid);
    }
    let action = match action.as_str() {
        "start" => Action::Start,
        "pause" => Action::Pause,
        "resume" => Action::Resume,
        _ => {
            return Err(ApiError::BadRequest(format!(
                "Unknown ambient action: {action}"
            )))
        }
    };
    let live = session_of(&state, &id, &sid)?;
    if matches!(action, Action::Start | Action::Resume) {
        if let Err(OpenError::Busy { .. }) = state.identities.ambient.may_listen(&live) {
            return Ok(conflict(
                "Ambient listening is already running for another document".into(),
                Some(live.phase()),
            ));
        }
        // REQ-PAP-351: the pinned speaker model is verified (and fetched once)
        // before listening; the session keeps its phase if that fails.
        // Issue #1098: without speaker labels the speaker model is not needed.
        if live.read(|core| core.diarization)
            && state.speech_engine.prepares_listening()
            && !scripted_listening()
        {
            crate::speech::listening::prepare()
                .await
                .map_err(ApiError::BadRequest)?;
        }
    }
    match live.act(action).map_err(ApiError::BadRequest)? {
        Ok(_) => Ok(Json(projection(&state, &live)).into_response()),
        Err(refused) => Ok(conflict(
            format!("The conversation cannot {} now", action_name(action)),
            Some(refused.phase),
        )),
    }
}

/// Issue #1128 / DET-PAP-358: correct the rest of the transcript before finishing.
fn correct_session(state: &AppState, id: &str, sid: &str) -> Result<Response, ApiError> {
    let live = session_of(state, id, sid)?;
    if !revision_ready(state) {
        return Ok(conflict(
            "Background correction is not set up".into(),
            Some(live.phase()),
        ));
    }
    match live.correct().map_err(ApiError::BadRequest)? {
        Ok(_) => Ok(Json(projection(state, &live)).into_response()),
        Err(refused) => Ok(conflict(
            "The conversation cannot be corrected now".into(),
            Some(refused.phase),
        )),
    }
}

/// ST-PAP-312: debug builds with the scripted listening fixture need no model.
pub(crate) fn scripted_listening() -> bool {
    cfg!(debug_assertions) && std::env::var_os("PAPYRUS_AMBIENT_TEST_SPEECH").is_some()
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Start => "start",
        Action::Pause => "pause",
        Action::Resume => "resume",
        Action::Finish => "finish",
        Action::Discard => "be discarded",
        Action::Keep => "be kept",
    }
}

/// Finish (or Keep after relaunch) carries the localized heading and segment note.
async fn finish_session(
    DocumentState(state): DocumentState,
    Path((id, sid)): Path<(String, String)>,
    Json(copy): Json<crate::ambient::render::Copy>,
) -> Result<Response, ApiError> {
    insert_session(state, id, sid, copy, Action::Finish).await
}

async fn keep_session(
    DocumentState(state): DocumentState,
    Path((id, sid)): Path<(String, String)>,
    Json(copy): Json<crate::ambient::render::Copy>,
) -> Result<Response, ApiError> {
    insert_session(state, id, sid, copy, Action::Keep).await
}

async fn insert_session(
    state: AppState,
    id: String,
    sid: String,
    copy: crate::ambient::render::Copy,
    action: Action,
) -> Result<Response, ApiError> {
    admitted()?;
    let live = session_of(&state, &id, &sid)?;
    let back = live.phase();
    match live
        .finish(action, copy.corrections)
        .map_err(ApiError::BadRequest)?
    {
        Ok(_) => {
            crate::http::ambient_insert::finish(
                &state,
                &live,
                &copy,
                if back == crate::ambient::session::Phase::Listening {
                    crate::ambient::session::Phase::Paused
                } else {
                    back
                },
            )
            .await
        }
        Err(refused) => Ok(conflict(
            format!("The conversation cannot {} now", action_name(action)),
            Some(refused.phase),
        )),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionPatch {
    diarization: Option<bool>,
    /// Issue #1106: a blank text restores the default.
    instructions: Option<String>,
    /// Issue #1132: accept corrections as they arrive.
    auto_accept: Option<bool>,
    /// Issue #1358: this conversation's Feedback and Correct as you go.
    feedback: Option<bool>,
    revision: Option<bool>,
}

/// Issue #1098 / DET-PAP-357: the speaker-labels switch, before Start and
/// (issue #1358) while listening or paused, like Feedback and Correct as you
/// go; issue #1106: the feedback instructions, until the conversation finishes.
/// Everything is validated before anything changes.
async fn patch_session(
    DocumentState(state): DocumentState,
    Path((id, sid)): Path<(String, String)>,
    Json(patch): Json<SessionPatch>,
) -> Result<Response, ApiError> {
    admitted()?;
    let live = session_of(&state, &id, &sid)?;
    let instructions = patch
        .instructions
        .as_deref()
        .map(settings::instructions)
        .transpose()
        .map_err(ApiError::BadRequest)?;
    if let Some(on) = patch.diarization {
        if let Err(refused) = live.set_diarization(on).map_err(ApiError::BadRequest)? {
            return Ok(conflict(
                "Speaker labels cannot be changed now".into(),
                Some(refused.phase),
            ));
        }
    }
    if let Some(text) = instructions {
        if let Err(refused) = live.set_instructions(text).map_err(ApiError::BadRequest)? {
            return Ok(conflict(
                "Feedback instructions cannot be changed now".into(),
                Some(refused.phase),
            ));
        }
    }
    if patch.feedback.is_some() || patch.revision.is_some() {
        if let Err(refused) = live
            .set_switches(patch.feedback, patch.revision)
            .map_err(ApiError::BadRequest)?
        {
            return Ok(conflict(
                "Feedback and corrections cannot be switched now".into(),
                Some(refused.phase),
            ));
        }
    }
    if let Some(on) = patch.auto_accept {
        if let Err(refused) = live.set_auto_accept(on).map_err(ApiError::BadRequest)? {
            return Ok(conflict(
                "Corrections can be accepted only while the conversation is open".into(),
                Some(refused.phase),
            ));
        }
    }
    Ok(Json(projection(&state, &live)).into_response())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewPatch {
    text: Option<String>,
    original: Option<String>,
    speaker: Option<crate::ambient::session::SpeakerDecision>,
    /// Issue #1135: the author's own words for the turn.
    edit: Option<String>,
}

/// Issue #1120 / DET-PAP-358: accept or reject a revision of one turn.
async fn review_turn(
    DocumentState(state): DocumentState,
    Path((id, sid, seq)): Path<(String, String, u64)>,
    Json(patch): Json<ReviewPatch>,
) -> Result<Response, ApiError> {
    admitted()?;
    let live = session_of(&state, &id, &sid)?;
    let outcome = match patch.edit {
        Some(text) => live.edit_turn(seq, text),
        None => live.review_revision(seq, patch.text, patch.original, patch.speaker),
    };
    match outcome.map_err(ApiError::BadRequest)? {
        Ok(_) => Ok(Json(projection(&state, &live)).into_response()),
        Err(crate::ambient::session::ReviewRefused::Phase(refused)) => Ok(conflict(
            "Corrections can be reviewed only while the conversation is open".into(),
            Some(refused.phase),
        )),
        Err(crate::ambient::session::ReviewRefused::Invalid(message)) => {
            Ok(conflict(message, None))
        }
    }
}

async fn discard_session(
    DocumentState(state): DocumentState,
    Path((id, sid)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let live = session_of(&state, &id, &sid)?;
    match live.act(Action::Discard).map_err(ApiError::BadRequest)? {
        Ok(_) => Ok(Json(projection(&state, &live)).into_response()),
        Err(refused) => Ok(conflict(
            "The conversation cannot be discarded now".into(),
            Some(refused.phase),
        )),
    }
}

/// Issue #1371 / DET-PAP-357: recognise one stretch marked as not
/// transcribed again. While listening the running recogniser takes it;
/// otherwise this opens a speech stream itself.
async fn recognise_gap(
    DocumentState(state): DocumentState,
    Path((id, sid, seq)): Path<(String, String, u64)>,
) -> Result<Response, ApiError> {
    admitted()?;
    let live = session_of(&state, &id, &sid)?;
    {
        let mut recognising = live.recognising.lock().expect("ambient recognising");
        if *recognising {
            return Ok(conflict(
                "This stretch is already being recognised again.".into(),
                Some(live.phase()),
            ));
        }
        *recognising = true;
    }
    let style = if live.read(|core| core.diarization) {
        crate::llm::speech::ListeningStyle::Attributed
    } else {
        crate::llm::speech::ListeningStyle::Unlabelled
    };
    let outcome = match live.request_gap(seq) {
        Some(answer) => answer
            .await
            .unwrap_or_else(|_| Err("Listening ended before the stretch was recognised.".into())),
        None => {
            match crate::http::ambient_recognition::Speech::prepare(&state, Some(style)).await {
                Ok(()) => {
                    crate::http::ambient_recognition::recognise_gap(&state, &live, style, seq).await
                }
                Err(fact) => Err(fact),
            }
        }
    };
    *live.recognising.lock().expect("ambient recognising") = false;
    eprintln!(
        "[ambient] session {}: recognised a stretch again ({})",
        live.id(),
        match &outcome {
            Ok(true) => "words".to_owned(),
            Ok(false) => "nothing".to_owned(),
            Err(fact) => format!("failed: {fact}"),
        }
    );
    match outcome {
        Ok(recognised) => {
            let mut body = projection(&state, &live);
            // Issue #1381: finished without an error, the stretch's mark is
            // gone whether or not it held words.
            body["recognised"] = recognised.into();
            Ok(Json(body).into_response())
        }
        Err(message) => Ok(conflict(message, Some(live.phase()))),
    }
}

/// NDJSON: the current session first, then every change as it happens.
async fn session_events(
    DocumentState(state): DocumentState,
    Path((id, sid)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let live = session_of(&state, &id, &sid)?;
    let mut rx = live.subscribe();
    let first = json!({ "type": "snapshot", "session": projection(&state, &live) });
    let (state_for_stream, live_for_stream) = (state.clone(), live.clone());
    let stream = async_stream::stream! {
        yield Ok::<String, std::convert::Infallible>(first.to_string() + "\n");
        // Issue #1100: a heartbeat line every second pushes the last event
        // through browsers (WebKit) that otherwise hold it back while the
        // conversation is quiet; the page ignores empty lines.
        let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(1));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = rx.recv() => match received {
                    Ok(event) => {
                        let terminal = matches!(&event, crate::ambient::session::Event::State { phase, .. }
                            if matches!(phase, crate::ambient::session::Phase::Finished | crate::ambient::session::Phase::Discarded));
                        yield Ok(serde_json::to_string(&event).unwrap_or_default() + "\n");
                        if terminal { break; }
                    }
                    // Issue #1100: a reader that fell behind gets the whole
                    // session again instead of silently missing events.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let again = json!({ "type": "snapshot", "session": projection(&state_for_stream, &live_for_stream) });
                        yield Ok(again.to_string() + "\n");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = heartbeat.tick() => yield Ok("\n".to_owned()),
            }
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/ambient/settings", get(read).patch(update))
        .route("/documents/{id}/ambient-sessions", post(open_session))
        .route(
            "/documents/{id}/ambient-sessions/current",
            get(current_session),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}",
            axum::routing::delete(discard_session).patch(patch_session),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/turns/{seq}",
            axum::routing::patch(review_turn),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/events",
            get(session_events),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/gaps/{seq}/recognise",
            post(recognise_gap),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/finish",
            post(finish_session),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/keep",
            post(keep_session),
        )
        .route(
            "/documents/{id}/ambient-sessions/{sid}/{action}",
            post(session_action),
        )
}
