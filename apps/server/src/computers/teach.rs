//! Teach: a person shows the agent a task on its computer's screen, and the agent writes it up as a
//! skill.
//!
//! A Teach session is part of the person's control of the screen (see [`super::control`]): it
//! starts once they have control and ends when they stop it, or with their control. While it runs,
//! `tuttofare-drive`'s recorder (`desktop/record.mjs`) logs their clicks, keys and windows and keeps
//! frames from just before each step. Stopping sends the agent the log and up to 30 frames as one
//! message, and hands the screen back; the agent answers with `propose_skill`, a draft the person
//! edits and saves (`skills::routes`). Control that ends any other way throws the recording away.
//! Nothing of a recording stays in the box once it ends.
//!
//! Each session names its recording with an id that every recorder action carries, so commands
//! for an old recording (a late discard) never touch a newer one. A stopping session still counts
//! as under way until it is handed back. The recorder lives on a lease the person's page renews
//! with control (`takeComputerControl` with `renew`): after a restart of Tuttofare it throws the
//! recording away by itself.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::control::Taken;
use super::{ComputerControl, TeachRefused};
use crate::agents::{self, AgentRecord, DesiredState};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};
use crate::triggers::{self, Delivery};

/// The longest outcome, in characters.
const MAX_OUTCOME: usize = 500;
/// The longest protected text, in bytes.
const MAX_PROTECTED: usize = 1000;
/// How long the recording waits for the agent to finish starting.
const DELIVERY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(start_teach))
        .routes(routes!(pause_teach))
        .routes(routes!(type_protected))
        .routes(routes!(stop_teach))
}

/// Whether the agent can be taught on its screen.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(super) struct TeachAvailability {
    pub available: bool,
    /// Why not, when it cannot.
    pub reason: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct StartTeachRequest {
    /// What the task achieves, such as "File this week's receipts as an expense report".
    pub outcome: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PauseTeachRequest {
    /// True to pause the recording, false to go on.
    pub paused: bool,
    /// Only for this session (`teach.id`): a late request for an older one never reaches a newer.
    pub session: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct TypeProtectedRequest {
    /// Typed where the keyboard focus is, and left out of the recording.
    pub text: String,
    /// Only for this session (`teach.id`): a late request for an older one never reaches a newer.
    pub session: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct StopTeachRequest {
    /// Throw the recording away instead of sending it to the agent.
    pub discard: Option<bool>,
    /// Stop only this session (`teach.id`): a late request for an older one never stops a newer.
    pub session: Option<String>,
}

/// Whether `agent` can be taught: it owns a computer with the screen tools, its model sees images,
/// and it runs.
///
/// # Errors
///
/// When the database cannot be read.
pub(super) async fn availability(
    state: &AppState,
    agent: &AgentRecord,
) -> ApiResult<TeachAvailability> {
    let place = agents::subagents::place(&state.db, agent).await?;
    let reason = if place.is_subagent() {
        Some("Teach the agent this computer belongs to.")
    } else if !state.computers.has_screen_tools(&agent.id).await? {
        Some("Only Tuttofare's own desktop computers can record a task so far.")
    } else if !state.agents.sees_images(&agent.model).await {
        Some("This agent's model cannot see images, so it cannot learn from a recording.")
    } else if agent.desired_state != DesiredState::Running {
        Some("Start the agent to teach it.")
    } else {
        None
    };
    Ok(TeachAvailability {
        available: reason.is_none(),
        reason: reason.map(str::to_owned),
    })
}

/// The agent `id`, when it can be taught.
async fn teachable(state: &AppState, current: &CurrentUser, id: &str) -> ApiResult<AgentRecord> {
    let agent = agents::get_for(&state.db, current, id).await?;
    if !state.computers.has(&agent.id).await? {
        return Err(super::no_computer());
    }
    match availability(state, &agent).await?.reason {
        Some(reason) => Err(ApiError::Conflict("teach_unavailable", reason)),
        None => Ok(agent),
    }
}

fn recording_lost() -> ApiError {
    ApiError::Conflict(
        "recording_lost",
        "The recording ended on the computer before it was stopped. Start again.".into(),
    )
}

fn control_lapsed() -> ApiError {
    ApiError::Conflict(
        "control_lapsed",
        "You no longer have control of this computer.".into(),
    )
}

/// Runs the recorder action `action` with `params` for recording `id`.
async fn recorder(
    state: &AppState,
    owner: &str,
    action: &str,
    id: &str,
    mut params: Value,
) -> ApiResult<RecorderAnswer> {
    if let Some(fields) = params.as_object_mut() {
        fields.insert("id".to_owned(), Value::String(id.to_owned()));
    }
    let request = json!({"action": action, "params": params});
    let answer = if action == "record_stop" {
        state.computers.drive_recording(owner, &request).await
    } else {
        state.computers.drive(owner, &request).await
    };
    recorder_answer(answer?)
}

fn not_teaching() -> ApiError {
    ApiError::Conflict(
        "not_teaching",
        "You are not recording a task on this computer.".into(),
    )
}

/// What `tuttofare-drive` answers to a recorder action.
#[derive(Deserialize)]
struct RecorderAnswer {
    ok: bool,
    error: Option<String>,
    /// The recording is no longer in the box: it ended there, lost touch, or another replaced it.
    #[serde(default)]
    gone: bool,
    /// For `record_stop`: the log.
    #[serde(default)]
    text: String,
    /// For `record_stop`: the frames, in order.
    #[serde(default)]
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
struct Frame {
    /// Base64.
    data: String,
    mime: String,
}

/// The answer of a recorder action, or why it failed.
fn recorder_answer(answer: Value) -> ApiResult<RecorderAnswer> {
    let failed = |detail: String| ApiError::Unavailable("screen_failed", detail);
    let answer: RecorderAnswer = serde_json::from_value(answer)
        .map_err(|error| failed(format!("The recorder answered oddly: {error}")))?;
    if answer.ok {
        Ok(answer)
    } else if answer.gone {
        Err(recording_lost())
    } else if answer
        .error
        .as_deref()
        .is_some_and(|error| error.starts_with("There is no action record_"))
    {
        // A desktop made before Teach has a helper without the recorder; Tuttofare does not
        // upgrade a box in place.
        Err(ApiError::Conflict(
            "teach_unavailable",
            "This computer was made before Teach existed and lacks its recorder. Delete the \
             computer and make a new one to teach the agent."
                .into(),
        ))
    } else {
        Err(failed(
            answer
                .error
                .unwrap_or_else(|| "The recorder failed.".to_owned()),
        ))
    }
}

/// Starts recording a task the signed-in person shows the agent, taking control of the screen for
/// them first. Their clicks, keys and the windows they use are recorded, with frames from just
/// before each step, until they stop. Handing control back, or losing it, throws the recording
/// away.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/teach",
    tag = "computers",
    operation_id = "startTeach",
    params(("id" = String, Path, description = "Agent id")),
    request_body = StartTeachRequest,
    responses(
        (status = OK, body = ComputerControl),
        (status = BAD_REQUEST, body = Problem, description = "No outcome, or one too long"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, the agent cannot be taught (`teach_unavailable`), someone else has control (`control_taken`), a recording is under way or stopping (`already_teaching`), or control ended while the recorder started (`control_lapsed`)"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The recorder did not start"),
    )
)]
async fn start_teach(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<StartTeachRequest>,
) -> ApiResult<Json<ComputerControl>> {
    let outcome = body.outcome.trim().to_owned();
    if outcome.is_empty() || outcome.chars().count() > MAX_OUTCOME {
        return Err(ApiError::BadRequest(
            "invalid_outcome",
            "Say in up to 500 characters what the task achieves.".into(),
        ));
    }
    let agent = teachable(&state, &current, &id).await?;
    let controls = state.computers.controls();
    controls
        .take(&agent.id, &current.user, true)
        .map_err(|Taken(holder)| {
            ApiError::Conflict(
                "control_taken",
                format!("{} has control of this computer.", holder.user_name),
            )
        })?;
    let session = controls
        .start_teach(&agent.id, &current.user.id, outcome)
        .map_err(|refused| match refused {
            TeachRefused::AlreadyTeaching => ApiError::Conflict(
                "already_teaching",
                "A task is already being recorded on this computer.".into(),
            ),
            TeachRefused::NotInControl => control_lapsed(),
        })?
        .teach
        .ok_or_else(|| ApiError::internal("the new session went missing"))?;
    if let Err(error) = recorder(&state, &agent.id, "record_start", &session.id, json!({})).await {
        controls.cancel_teach(&agent.id, &current.user.id, &session.id);
        state
            .computers
            .discard_recording(&agent.id, &session.id)
            .await;
        return Err(error);
    }
    // Recording now. Control may have ended while the recorder started, before there was
    // anything to discard.
    if controls.started_teach(&agent.id, &current.user.id, &session.id) {
        controls
            .holder(&agent.id)
            .map(Json)
            .ok_or_else(control_lapsed)
    } else {
        state
            .computers
            .discard_recording(&agent.id, &session.id)
            .await;
        Err(control_lapsed())
    }
}

/// Pauses the recording, or goes on with it. Nothing done while paused is recorded.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/teach/pause",
    tag = "computers",
    operation_id = "pauseTeach",
    params(("id" = String, Path, description = "Agent id")),
    request_body = PauseTeachRequest,
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, the person is not recording (`not_teaching`), or the recording ended in the box (`recording_lost`)"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The recorder failed"),
    )
)]
async fn pause_teach(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<PauseTeachRequest>,
) -> ApiResult<StatusCode> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let controls = state.computers.controls();
    // One pause or resume at a time per computer, the recorder's and ours together, so the state
    // shown never parts from the recorder's.
    let _turn = state.computers.teach_turn(&agent.id).await?;
    let session = controls
        .recording(&agent.id, &current.user.id)
        .filter(|session| body.session.as_ref().is_none_or(|id| *id == session.id))
        .ok_or_else(not_teaching)?;
    recorder(
        &state,
        &agent.id,
        "record_pause",
        &session.id,
        json!({"paused": body.paused}),
    )
    .await?;
    if controls.pause_teach(&agent.id, &current.user.id, &session.id, body.paused) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_teaching())
    }
}

/// Types text on the screen, where the keyboard focus is, without recording it: for passwords and
/// other values the agent must not learn. The agent's log shows `‹protected›` in its place.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/teach/type",
    tag = "computers",
    operation_id = "typeProtected",
    params(("id" = String, Path, description = "Agent id")),
    request_body = TypeProtectedRequest,
    responses(
        (status = NO_CONTENT),
        (status = BAD_REQUEST, body = Problem, description = "No text, or too much"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, the person is not recording (`not_teaching`), or the recording ended in the box (`recording_lost`)"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The recorder failed"),
    )
)]
async fn type_protected(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<TypeProtectedRequest>,
) -> ApiResult<StatusCode> {
    if body.text.is_empty() || body.text.len() > MAX_PROTECTED || body.text.contains('\0') {
        return Err(ApiError::BadRequest(
            "invalid_text",
            "Give up to 1000 bytes of text to type.".into(),
        ));
    }
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let session = state
        .computers
        .controls()
        .recording(&agent.id, &current.user.id)
        .filter(|session| body.session.as_ref().is_none_or(|id| *id == session.id))
        .ok_or_else(not_teaching)?;
    // Typing is using the screen.
    if !state
        .computers
        .controls()
        .input(&agent.id, &current.user.id)
    {
        return Err(not_teaching());
    }
    recorder(
        &state,
        &agent.id,
        "record_protected",
        &session.id,
        json!({"text": body.text}),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends the recording and hands the screen back. The agent gets what was recorded, unless
/// `discard`, and answers with a draft skill (`status.skill_drafts`) for the person to check.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/teach/stop",
    tag = "computers",
    operation_id = "stopTeach",
    params(("id" = String, Path, description = "Agent id")),
    request_body = StopTeachRequest,
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, the person is not recording (`not_teaching`), control ended while it stopped (`control_lapsed`), the recording ended in the box (`recording_lost`), nothing was recorded (`nothing_recorded`), or the agent was stopped (`agent_stopped`)"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The recorder failed, or the agent was not ready"),
    )
)]
async fn stop_teach(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<StopTeachRequest>,
) -> ApiResult<StatusCode> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let controls = state.computers.controls();
    // From here the session is `stopping`: nobody starts another until it is handed back.
    let session = controls
        .stop_teach(&agent.id, &current.user.id, body.session.as_deref())
        .ok_or_else(not_teaching)?;
    if body.discard == Some(true) {
        state
            .computers
            .discard_recording(&agent.id, &session.id)
            .await;
        if !controls.finish_teach(&agent.id, &current.user.id, &session.id) {
            tracing::debug!(agent = %agent.id, "control ended while the recording was discarded");
        }
        return Ok(StatusCode::NO_CONTENT);
    }
    let stopped = recorder(&state, &agent.id, "record_stop", &session.id, json!({})).await;
    // Control that ended meanwhile gave the recording up: it reaches nobody.
    if !controls.finish_teach(&agent.id, &current.user.id, &session.id) {
        state
            .computers
            .discard_recording(&agent.id, &session.id)
            .await;
        return Err(control_lapsed());
    }
    let answer = match stopped {
        Ok(answer) => answer,
        Err(error) => {
            state
                .computers
                .discard_recording(&agent.id, &session.id)
                .await;
            return Err(error);
        }
    };
    let log = answer.text.trim();
    if log.is_empty() {
        return Err(ApiError::Conflict(
            "nothing_recorded",
            "Nothing was recorded: do the task on the screen while recording.".into(),
        ));
    }
    let images: Vec<Value> = answer
        .frames
        .iter()
        .map(|frame| json!({"type": "image", "data": frame.data, "mimeType": frame.mime}))
        .collect();
    let message = lesson(&current.user.name, &session.outcome, log, images.len());
    match triggers::deliver_with_images(
        &state.db,
        &state.agents,
        &agent.id,
        &message,
        &images,
        DELIVERY_WAIT,
    )
    .await
    {
        Delivery::Delivered | Delivery::Queued => Ok(StatusCode::NO_CONTENT),
        Delivery::AgentStopped => Err(ApiError::Conflict(
            "agent_stopped",
            "The agent was stopped, so the recording could not reach it.".into(),
        )),
        Delivery::NotReady => Err(ApiError::Unavailable(
            "agent_not_ready",
            "The agent was not ready in time, so the recording could not reach it.".into(),
        )),
        Delivery::Failed(error) => {
            tracing::warn!(agent = %agent.id, %error, "could not send a recording");
            Err(ApiError::Unavailable(
                "agent_not_ready",
                "The recording could not reach the agent. Try again.".into(),
            ))
        }
    }
}

/// What the agent reads after a demonstration.
fn lesson(person: &str, outcome: &str, log: &str, frames: usize) -> String {
    let frames = match frames {
        0 => "No frames came with it.".to_owned(),
        1 => "The attached image is a frame from the recording, taken just before the step that \
              names it (frame 1). A red box marks where a click landed."
            .to_owned(),
        n => format!(
            "The {n} attached images are frames from the recording, in order (the first is frame \
             1), each taken just before the step that names it. A red box marks where a click \
             landed."
        ),
    };
    format!(
        "{person} showed you a task on your computer's screen, for you to learn as a skill.\n\n\
         What it achieves: {outcome}\n\n\
         What they did, in order (minutes:seconds from the start; positions in the frames' \
         pixels):\n\n{log}\n\n{frames}\n\n\
         Write the task up as a skill and propose it with propose_skill, for them to check and \
         save:\n\
         - Describe each step by what is on screen (a button's label, a field's name, the page or \
         program), not by coordinates, so it still works when the layout moves.\n\
         - Write {{{{placeholders}}}} for values that change from one run to the next, and for \
         anything shown as ‹redacted› or ‹protected›: never write such values down or guess \
         them.\n\
         - Leave out mistakes and detours.\n\
         - Say how to tell that the task is done.\n\
         Do not do the task now. Ask {person} if a step is unclear."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_without_the_recorder_says_so() {
        let error = recorder_answer(json!({
            "ok": false,
            "error": "There is no action record_start.",
        }))
        .err()
        .unwrap();
        assert!(matches!(error, ApiError::Conflict("teach_unavailable", _)));
        assert!(matches!(
            recorder_answer(json!({"ok": false, "gone": true}))
                .err()
                .unwrap(),
            ApiError::Conflict("recording_lost", _)
        ));
        assert!(recorder_answer(json!({"ok": true, "text": "Recording."})).is_ok());
    }

    #[test]
    fn the_lesson_names_the_outcome_and_frames() {
        let text = lesson("Ann", "File the invoice", "[00:01] left click", 3);
        assert!(text.contains("What it achieves: File the invoice"));
        assert!(text.contains("[00:01] left click"));
        assert!(text.contains("The 3 attached images"));
        assert!(text.contains("{{placeholders}}"));
        assert!(text.contains("propose_skill"));
    }
}
