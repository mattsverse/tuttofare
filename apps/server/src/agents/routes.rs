use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures_util::{Stream, StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::stream::{Live, Offset};
use super::{
    AgentFields, AgentRecord, AgentStatus, AnswerError, Avatar, DesiredState, InputAnswer,
    StatusChange, Subtask, TaskState, subagents,
};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};
use crate::runtime::{Disposition, PiProcess, RpcError};
use crate::time::now_millis;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_agents, create_agent))
        .routes(routes!(get_agent, update_agent, delete_agent))
        .routes(routes!(start_agent))
        .routes(routes!(stop_agent))
        .routes(routes!(abort_agent))
        .routes(routes!(list_messages, send_message))
        .routes(routes!(agent_events))
        .routes(routes!(answer_input))
        .routes(routes!(agent_statuses))
        .routes(routes!(list_subagents, clear_subagents))
}

#[derive(Serialize, ToSchema)]
pub(super) struct Agent {
    pub id: String,
    /// The space it belongs to.
    pub space_id: String,
    pub name: String,
    /// What the agent is for, in a sentence or two. The agent can change it itself.
    pub description: String,
    /// The agent can change its avatar itself.
    pub avatar: Avatar,
    /// `provider/model-id`, such as `anthropic/claude-sonnet-5-5`.
    pub model: String,
    /// Appended to pi's system prompt.
    pub instructions: String,
    /// What the agent should be doing. The server restores it on start.
    pub desired_state: DesiredState,
    /// What the agent's process is doing right now.
    pub status: AgentStatus,
    /// Set when another agent started this one for a task.
    pub subtask: Option<Subtask>,
    /// How many sub-agents it may have running at once. 0 turns them off.
    pub max_subagents: i64,
    /// The model its sub-agents start on when it names none, `provider/model-id`. `null`: its own
    /// model. If it is unavailable when a sub-agent starts, the sub-agent gets the agent's model.
    pub subagent_model: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateAgentRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Defaults to the `bottts-neutral` style seeded with the agent's id.
    pub avatar: Option<Avatar>,
    pub model: String,
    #[serde(default)]
    pub instructions: String,
    /// How many sub-agents it may have running at once, 0 to 20. Defaults to 5.
    pub max_subagents: Option<i64>,
    /// Start the agent right away. Defaults to true.
    #[serde(default = "default_true")]
    pub start: bool,
}

/// Changes to an agent. Omitted fields keep their value. A running agent restarts when its model
/// or instructions change.
#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateAgentRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub avatar: Option<Avatar>,
    pub model: Option<String>,
    pub instructions: Option<String>,
    /// 0 to 20. Turning sub-agents on or off restarts a running agent.
    pub max_subagents: Option<i64>,
    /// The model its sub-agents start on, `provider/model-id`; an empty string uses the agent's
    /// own. Applies to sub-agents started afterwards; it restarts nothing.
    pub subagent_model: Option<String>,
}

/// How many sub-agents were cleared.
#[derive(Serialize, ToSchema)]
pub(super) struct ClearSubagentsResponse {
    pub deleted: usize,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SendMessageRequest {
    pub message: String,
    /// The AG-UI run id the client waits on. The run the message starts takes it, and the event
    /// stream finishes it even when no run starts.
    pub run_id: Option<String>,
    /// The client's id for this user message; the event stream uses it for pi's copy.
    pub message_id: Option<String>,
}

/// What the agent did with a message.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum MessageDisposition {
    /// A run started. Watch the event stream for `agent_settled`.
    Started,
    /// The agent was busy; the message runs when the current work is done.
    Queued,
    /// A command consumed the message; no run started.
    Handled,
}

/// An answer to one of `status.pending_input`. Send `value` for `select`, `input` and `editor`,
/// `confirmed` for `confirm`, `answers` for a `form`, or none of them to dismiss the question. A `takeover` takes a `value` (a
/// note for the agent, may be empty) once done, which also hands back control, or neither to
/// decline.
#[derive(Deserialize, ToSchema)]
pub(super) struct AnswerInputRequest {
    pub value: Option<String>,
    pub confirmed: Option<bool>,
    /// The options picked, for a typed `ask_user` question (`ask`): one for `choice`, any for
    /// `multi_choice`.
    pub selected: Option<Vec<String>>,
    /// A note to go with `confirmed` or `selected`, for a typed question with `allow_other`.
    pub note: Option<String>,
    /// The question's `fields` filled in, by name. They go with its first option.
    #[serde(default)]
    pub fields: std::collections::BTreeMap<String, String>,
    /// For a `form`: one answer per question, in order.
    pub answers: Option<Vec<FormAnswer>>,
    /// The AG-UI run id the client resumes as; the agent's continued work streams under it.
    pub run_id: Option<String>,
}

/// The answer to one question of a `form`, as to a typed question on its own: one of `value`,
/// `confirmed` or `selected`, and a `note` where the question has `allow_other`.
#[derive(Deserialize, ToSchema)]
pub(super) struct FormAnswer {
    pub value: Option<String>,
    pub confirmed: Option<bool>,
    pub selected: Option<Vec<String>>,
    pub note: Option<String>,
}

fn invalid_answer() -> ApiError {
    ApiError::BadRequest(
        "invalid_answer",
        "Send one of a value, a confirmation, a selection or answers.".into(),
    )
}

/// One answer: exactly one of `value`, `confirmed` and `selected`.
fn one_answer(
    value: Option<String>,
    confirmed: Option<bool>,
    selected: Option<Vec<String>>,
) -> Option<InputAnswer> {
    match (value, confirmed, selected) {
        (Some(value), None, None) => Some(InputAnswer::Value(value)),
        (None, Some(confirmed), None) => Some(InputAnswer::Confirmed(confirmed)),
        (None, None, Some(selected)) => Some(InputAnswer::Selected(selected)),
        _ => None,
    }
}

/// One agent's status, on the stream of every agent.
#[derive(Serialize, ToSchema)]
pub(super) struct AgentStatusEvent {
    pub agent_id: String,
    pub status: AgentStatus,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SendMessageResponse {
    pub disposition: MessageDisposition,
}

#[derive(Serialize, ToSchema)]
pub(super) struct MessagesResponse {
    /// pi `AgentMessage` objects (`user`, `assistant`, `toolResult`, …), oldest first.
    #[schema(value_type = Vec<Object>)]
    pub messages: Vec<Value>,
}

const fn default_true() -> bool {
    true
}

/// Client-chosen ids end up in every subscriber's stream: keep them short and printable.
fn client_id(id: Option<String>, field: &str) -> ApiResult<Option<String>> {
    match id {
        Some(id)
            if id.is_empty() || id.len() > 128 || !id.chars().all(|c| c.is_ascii_graphic()) =>
        {
            Err(ApiError::BadRequest(
                "invalid_id",
                format!("{field} must be 1 to 128 visible ASCII characters."),
            ))
        }
        id => Ok(id),
    }
}

fn view(state: &AppState, agent: AgentRecord) -> Agent {
    Agent {
        status: state.agents.status(&agent.id),
        id: agent.id,
        space_id: agent.space_id,
        name: agent.name,
        description: agent.description,
        avatar: agent.avatar,
        model: agent.model,
        instructions: agent.instructions,
        desired_state: agent.desired_state,
        subtask: agent.subtask,
        max_subagents: agent.max_subagents,
        subagent_model: agent.subagent_model,
        created_at: agent.created_at,
        updated_at: agent.updated_at,
    }
}

fn running_process(state: &AppState, id: &str) -> ApiResult<Arc<PiProcess>> {
    state.agents.process(id).ok_or_else(|| {
        ApiError::Conflict(
            "agent_not_running",
            "The agent is not running. Start it and try again.".into(),
        )
    })
}

fn rpc_error(error: RpcError) -> ApiError {
    match error {
        RpcError::Rejected { message, .. } => ApiError::BadRequest("agent_rejected", message),
        RpcError::Closed => ApiError::Conflict(
            "agent_not_running",
            "The agent stopped while handling the request.".into(),
        ),
        error @ (RpcError::Spawn(_) | RpcError::InvalidCommand(_)) => ApiError::internal(error),
    }
}

/// The space's agents, without sub-agents.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/agents",
    tag = "agents",
    operation_id = "listAgents",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<Agent>), (status = NOT_FOUND, body = Problem))
)]
async fn list_agents(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<Agent>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let agents = super::list(&state.db, &space_id).await?;
    Ok(Json(
        agents
            .into_iter()
            .map(|agent| view(&state, agent))
            .collect(),
    ))
}

/// Creates an agent in the space and, unless `start` is false, starts it.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/agents",
    tag = "agents",
    operation_id = "createAgent",
    params(("space_id" = String, Path)),
    request_body = CreateAgentRequest,
    responses(
        (status = CREATED, body = Agent),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The space's secret manager cannot be read"),
    )
)]
async fn create_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<CreateAgentRequest>,
) -> ApiResult<(StatusCode, Json<Agent>)> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let fields = AgentFields {
        name: super::validate_name(&body.name)?,
        description: super::validate_description(&body.description)?,
        avatar: body
            .avatar
            .as_ref()
            .map(super::validate_avatar)
            .transpose()?,
        model: super::validate_model(&body.model)?,
        instructions: super::validate_instructions(&body.instructions)?,
        max_subagents: super::validate_max_subagents(
            body.max_subagents.unwrap_or(super::DEFAULT_MAX_SUBAGENTS),
        )?,
        subagent_model: None,
    };
    crate::providers::check_model(&state.secrets, &state.db, &space_id, &fields.model).await?;
    let desired = if body.start {
        DesiredState::Running
    } else {
        DesiredState::Stopped
    };
    let agent = super::create(&state.db, &space_id, fields, desired).await?;
    if body.start {
        state.agents.start(&agent.id).await;
    }
    Ok((StatusCode::CREATED, Json(view(&state, agent))))
}

/// One agent.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}",
    tag = "agents",
    operation_id = "getAgent",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = Agent), (status = NOT_FOUND, body = Problem))
)]
async fn get_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Agent>> {
    let agent = super::get_for(&state.db, &current, &id).await?;
    Ok(Json(view(&state, agent)))
}

/// Changes an agent's name, description, avatar, model, instructions or sub-agent settings.
#[utoipa::path(
    patch,
    path = "/api/v1/agents/{id}",
    tag = "agents",
    operation_id = "updateAgent",
    params(("id" = String, Path, description = "Agent id")),
    request_body = UpdateAgentRequest,
    responses(
        (status = OK, body = Agent),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The space's secret manager cannot be read"),
    )
)]
async fn update_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateAgentRequest>,
) -> ApiResult<Json<Agent>> {
    let mut agent = super::get_for(&state.db, &current, &id).await?;
    let before = (
        agent.model.clone(),
        agent.instructions.clone(),
        agent.max_subagents > 0,
    );
    if let Some(name) = body.name {
        agent.name = super::validate_name(&name)?;
    }
    if let Some(description) = body.description {
        agent.description = super::validate_description(&description)?;
    }
    if let Some(avatar) = body.avatar {
        agent.avatar = super::validate_avatar(&avatar)?;
    }
    if let Some(model) = body.model {
        agent.model = super::validate_model(&model)?;
        crate::providers::check_model(&state.secrets, &state.db, &agent.space_id, &agent.model)
            .await?;
    }
    if let Some(instructions) = body.instructions {
        agent.instructions = super::validate_instructions(&instructions)?;
    }
    if let Some(max) = body.max_subagents {
        agent.max_subagents = super::validate_max_subagents(max)?;
    }
    if let Some(model) = body.subagent_model {
        agent.subagent_model = if model.trim().is_empty() {
            None
        } else {
            let model = super::validate_model(&model)?;
            crate::providers::check_model(&state.secrets, &state.db, &agent.space_id, &model)
                .await?;
            Some(model)
        };
    }
    agent.updated_at = now_millis();
    super::update(&state.db, &agent).await?;
    let changed = before
        != (
            agent.model.clone(),
            agent.instructions.clone(),
            agent.max_subagents > 0,
        );
    if changed && agent.desired_state == DesiredState::Running {
        state.agents.restart(&agent.id).await;
    }
    Ok(Json(view(&state, agent)))
}

/// Stops an agent and deletes it with its files, conversation history, computer and sub-agents.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}",
    tag = "agents",
    operation_id = "deleteAgent",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn delete_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let agent = super::get_for(&state.db, &current, &id).await?;
    subagents::delete_descendants(&state.agents, &agent.id).await?;
    state.channels.stop_agent(&agent.id).await?;
    state.agents.stop(&agent.id).await;
    match state.computers.destroy(&agent.id).await {
        Ok(()) => {}
        // A sub-agent's computer goes with it, or the sub-agent stays so trying again removes both.
        Err(error) if agent.subtask.is_some() => return Err(error),
        // The box would outlive the agent's row. Its container carries a `tuttofare.agent` label,
        // so one left behind here can still be found and removed by hand.
        Err(error) => {
            tracing::warn!(agent = %agent.id, %error, "could not remove the agent's computer");
        }
    }
    super::delete(&state.db, &agent.id).await?;
    subagents::forget_outputs(&agent.id);
    state
        .agents
        .forget(&agent.id)
        .await
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Starts an agent and keeps it running, also across server restarts.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/start",
    tag = "agents",
    operation_id = "startAgent",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = Agent), (status = NOT_FOUND, body = Problem))
)]
async fn start_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Agent>> {
    let agent = set_desired(&state, &current, &id, DesiredState::Running).await?;
    state.agents.start(&agent.id).await;
    Ok(Json(view(&state, agent)))
}

/// Stops an agent and its sub-agents. It stays stopped until started again.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/stop",
    tag = "agents",
    operation_id = "stopAgent",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = Agent), (status = NOT_FOUND, body = Problem))
)]
async fn stop_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Agent>> {
    let agent = set_desired(&state, &current, &id, DesiredState::Stopped).await?;
    subagents::stop_descendants(&state.agents, &agent.id).await?;
    if agent.subtask.is_some() {
        // Also records a cancelled task.
        subagents::stop(&state.agents, &agent.id).await?;
    } else {
        state.agents.stop(&agent.id).await;
    }
    let agent = super::get_for(&state.db, &current, &id).await?;
    Ok(Json(view(&state, agent)))
}

async fn set_desired(
    state: &AppState,
    current: &CurrentUser,
    id: &str,
    desired: DesiredState,
) -> ApiResult<AgentRecord> {
    let mut agent = super::get_for(&state.db, current, id).await?;
    if agent.desired_state != desired {
        agent.desired_state = desired;
        agent.updated_at = now_millis();
        super::update(&state.db, &agent).await?;
    }
    Ok(agent)
}

/// Aborts the agent's current work. Queued messages still run.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/abort",
    tag = "agents",
    operation_id = "abortAgent",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent is not running"),
    )
)]
async fn abort_agent(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    super::get_for(&state.db, &current, &id).await?;
    let pi = running_process(&state, &id)?;
    state.agents.abort(&id, &pi).await.map_err(rpc_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The agent's conversation. Needs a running agent.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/messages",
    tag = "agents",
    operation_id = "listMessages",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = OK, body = MessagesResponse),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent is not running"),
    )
)]
async fn list_messages(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<MessagesResponse>> {
    super::get_for(&state.db, &current, &id).await?;
    let mut data = running_process(&state, &id)?
        .request(json!({"type": "get_messages"}))
        .await
        .map_err(rpc_error)?;
    let messages = match data.get_mut("messages").map(Value::take) {
        Some(Value::Array(messages)) => messages,
        _ => Vec::new(),
    };
    Ok(Json(MessagesResponse { messages }))
}

/// Sends a message to the agent. While it is busy the message is queued as a follow-up. The
/// reply arrives on the event stream.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/messages",
    tag = "agents",
    operation_id = "sendMessage",
    params(("id" = String, Path, description = "Agent id")),
    request_body = SendMessageRequest,
    responses(
        (status = OK, body = SendMessageResponse),
        (status = BAD_REQUEST, body = Problem, description = "Empty message, or pi refused it (for example: no API key for the model)"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent is not running"),
    )
)]
async fn send_message(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<SendMessageRequest>,
) -> ApiResult<Json<SendMessageResponse>> {
    super::get_for(&state.db, &current, &id).await?;
    if body.message.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "empty_message",
            "Write a message first.".into(),
        ));
    }
    let run_id = client_id(body.run_id, "run_id")?;
    let message_id = client_id(body.message_id, "message_id")?;
    let process = running_process(&state, &id)?;
    if let Some(run_id) = &run_id {
        let echo = message_id
            .clone()
            .map(|message_id| (message_id, body.message.clone()));
        state.agents.expect_run(&id, run_id, echo);
    }
    let disposition = process.prompt(&body.message).await;
    if let Some(run_id) = &run_id
        && !matches!(disposition, Ok(Disposition::Started | Disposition::Queued))
    {
        state.agents.release_run(&id, run_id, message_id.as_deref());
    }
    let disposition = disposition.map_err(rpc_error)?;
    Ok(Json(SendMessageResponse {
        disposition: match disposition {
            Disposition::Started => MessageDisposition::Started,
            Disposition::Queued => MessageDisposition::Queued,
            Disposition::Handled => MessageDisposition::Handled,
        },
    }))
}

#[derive(Deserialize)]
struct EventsQuery {
    offset: Option<String>,
    live: Option<String>,
    cursor: Option<String>,
}

/// The agent's conversation as a [Durable Streams](https://durablestreams.com) JSON stream of
/// [AG-UI](https://docs.ag-ui.com) events, which readers resume from the `Stream-Next-Offset` of
/// their last read. Without `live` it returns what there is as a JSON array; `live=long-poll` waits
/// for more when there is nothing new (`204` when none comes); `live=sse` streams `data` events
/// (JSON arrays), each followed by a `control` event with the offset to resume from.
///
/// Read from the start, it opens with a `MESSAGES_SNAPSHOT` of the conversation and the run in
/// progress or the questions waiting for an answer, then follows the agent. Runs take the `run_id`
/// of the send that started them; questions end a run with an `interrupt` outcome whose items carry
/// the `InputRequest` in `metadata["tuttofare:inputRequest"]`. Each run ends with a fresh snapshot
/// of the conversation as pi stored it, which stands for everything before it: an older offset is
/// gone (`410`), and the reader drops the runs and questions it follows and reads from the start.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/events",
    tag = "agents",
    operation_id = "streamAgentEvents",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("offset" = Option<String>, Query, description = "`-1` (the default) to read from the start, `now` for only what comes next, or a `Stream-Next-Offset`"),
        ("live" = Option<String>, Query, description = "`long-poll` or `sse` to follow the agent; none to read what there is"),
        ("cursor" = Option<String>, Query, description = "The `Stream-Cursor` of the last live read"),
    ),
    responses(
        (status = OK, content_type = "application/json", body = Vec<Object>, description = "AG-UI events; a `text/event-stream` with `live=sse`"),
        (status = NO_CONTENT, description = "Long-poll: nothing new came"),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = GONE, body = Problem, description = "The offset is older than the latest snapshot or past the end: drop the runs and questions followed and read from the start"),
    )
)]
async fn agent_events(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> ApiResult<Response> {
    super::get_for(&state.db, &current, &id).await?;
    let from = Offset::parse(query.offset.as_deref()).ok_or_else(|| {
        ApiError::BadRequest(
            "invalid_offset",
            "offset must be -1, now or a Stream-Next-Offset.".into(),
        )
    })?;
    let live = match query.live.as_deref() {
        None => None,
        Some("long-poll") => Some(Live::LongPoll),
        Some("sse") => Some(Live::Sse),
        Some(_) => {
            return Err(ApiError::BadRequest(
                "invalid_live",
                "live must be long-poll or sse.".into(),
            ));
        }
    };
    super::stream::respond(
        state.agents.chat_stream(&id),
        from,
        live,
        query.cursor.as_deref(),
    )
    .await
}

fn json_event(name: &str, data: &impl Serialize) -> SseEvent {
    SseEvent::default()
        .event(name)
        .json_data(data)
        .unwrap_or_else(|_| SseEvent::default().comment("unserializable event"))
}

/// Answers a question the agent asked (`status.pending_input`). The agent continues at once.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/input/{request_id}",
    tag = "agents",
    operation_id = "answerInput",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("request_id" = String, Path, description = "The question's id"),
    ),
    request_body = AnswerInputRequest,
    responses(
        (status = NO_CONTENT),
        (status = BAD_REQUEST, body = Problem, description = "The answer does not fit the question"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent is no longer waiting for this answer, or someone else has control of the computer (`control_taken`)"),
    )
)]
async fn answer_input(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, request_id)): Path<(String, String)>,
    Json(body): Json<AnswerInputRequest>,
) -> ApiResult<StatusCode> {
    let agent = super::get_for(&state.db, &current, &id).await?;
    let answer = match (body.value, body.confirmed, body.selected, body.answers) {
        (None, None, None, None) if body.note.is_none() => InputAnswer::Cancelled,
        (None, None, None, Some(answers)) => InputAnswer::Form(
            answers
                .into_iter()
                .map(|answer| {
                    one_answer(answer.value, answer.confirmed, answer.selected)
                        .map(|one| (one, answer.note))
                })
                .collect::<Option<_>>()
                .ok_or_else(invalid_answer)?,
        ),
        (value, confirmed, selected, None) => {
            one_answer(value, confirmed, selected).ok_or_else(invalid_answer)?
        }
        _ => return Err(invalid_answer()),
    };
    // Anyone may dismiss it; only owners may answer it.
    if answer != InputAnswer::Cancelled && state.agents.owners_only(&id, &request_id) {
        crate::spaces::require_owner(&state.db, &current, &agent.space_id)
            .await
            .map_err(|error| match error {
                ApiError::Forbidden => ApiError::Refused(
                    "owners_only",
                    "Only an owner of this space can answer this.".into(),
                ),
                other => other,
            })?;
    }
    let run_id = client_id(body.run_id, "run_id")?;
    if let Some(run_id) = &run_id {
        state.agents.expect_run(&id, run_id, None);
    }
    let answered = state.agents.answer(
        &id,
        &request_id,
        answer,
        body.note,
        body.fields,
        &current.user,
    );
    if let (Some(run_id), Err(_)) = (&run_id, &answered) {
        // The client's resumed run ends with the questions still open, if any, so it keeps
        // showing them (this one, when it was refused) rather than a finished run.
        state.agents.refuse_run(&id, run_id);
    }
    answered.map_err(|error| match error {
        AnswerError::NotPending => ApiError::Conflict(
            "input_not_pending",
            "The agent is no longer waiting for this answer.".into(),
        ),
        AnswerError::Mismatch => ApiError::BadRequest(
            "invalid_answer",
            "This question expects a different kind of answer.".into(),
        ),
        AnswerError::ControlTaken(holder) => ApiError::Conflict(
            "control_taken",
            format!("{holder} has control of this computer; only they can hand it back."),
        ),
        AnswerError::Rpc(error) => rpc_error(error),
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// The status of every agent of the space, sub-agents included, as server-sent events:
/// first one `status` event per agent, then one per change. Each carries an `AgentStatusEvent`. `lagged` means
/// changes were dropped, so refetch the agent list.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/agents/events",
    tag = "agents",
    operation_id = "streamAgentStatuses",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, content_type = "text/event-stream", body = AgentStatusEvent),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn agent_statuses(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    // Subscribe before listing, so a change in between is not missed.
    let changes = state.agents.watch_all();
    let ids = super::all_ids(&state.db, &space_id).await?;
    let first: Vec<_> = ids
        .iter()
        .map(|id| {
            Ok(status_change_event(&StatusChange {
                agent_id: id.clone(),
                status: state.agents.status(id),
            }))
        })
        .collect();
    // Whether each agent seen so far is in the space. Agents created later are looked up once.
    let owned: Arc<std::sync::Mutex<HashMap<String, bool>>> = Arc::new(std::sync::Mutex::new(
        ids.into_iter().map(|id| (id, true)).collect(),
    ));
    let rest = BroadcastStream::new(changes).filter_map(move |item| {
        let (state, owned, space_id) = (state.clone(), Arc::clone(&owned), space_id.clone());
        async move {
            let change = match item {
                Ok(change) => change,
                Err(BroadcastStreamRecvError::Lagged(_)) => {
                    return Some(Ok(SseEvent::default().event("lagged").data("")));
                }
            };
            let known = owned
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&change.agent_id)
                .copied();
            let mine = if let Some(mine) = known {
                mine
            } else {
                let Ok(agent) = super::get(&state.db, &change.agent_id).await else {
                    return None;
                };
                let mine = agent.is_some_and(|agent| agent.space_id == space_id);
                owned
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(change.agent_id.clone(), mine);
                mine
            };
            mine.then(|| Ok(status_change_event(&change)))
        }
    });
    Ok(Sse::new(stream::iter(first).chain(rest)).keep_alive(KeepAlive::default()))
}

fn status_change_event(change: &StatusChange) -> SseEvent {
    json_event(
        "status",
        &AgentStatusEvent {
            agent_id: change.agent_id.clone(),
            status: change.status.clone(),
        },
    )
}

/// The agent's sub-agents, oldest first.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/subagents",
    tag = "agents",
    operation_id = "listSubagents",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = Vec<Agent>), (status = NOT_FOUND, body = Problem))
)]
async fn list_subagents(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Agent>>> {
    super::get_for(&state.db, &current, &id).await?;
    let children = super::children(&state.db, &id).await?;
    Ok(Json(
        children
            .into_iter()
            .map(|child| view(&state, child))
            .collect(),
    ))
}

/// Deletes the agent's sub-agents that are not working, with their conversations.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}/subagents",
    tag = "agents",
    operation_id = "clearSubagents",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = ClearSubagentsResponse), (status = NOT_FOUND, body = Problem))
)]
async fn clear_subagents(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ClearSubagentsResponse>> {
    super::get_for(&state.db, &current, &id).await?;
    let mut deleted = 0;
    for child in super::children(&state.db, &id).await? {
        let working = child
            .subtask
            .as_ref()
            .is_some_and(|subtask| subtask.state == TaskState::Working)
            || state.agents.status(&child.id).busy;
        if working {
            continue;
        }
        subagents::delete_descendants(&state.agents, &child.id).await?;
        subagents::delete(&state.agents, &child.id).await?;
        deleted += 1;
    }
    Ok(Json(ClearSubagentsResponse { deleted }))
}
