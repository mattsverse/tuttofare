use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{Channel, ChannelKind, ChatAccount, Credentials};
use crate::agents::AgentRecord;
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_agent_channels))
        .routes(routes!(set_agent_channel, delete_agent_channel))
        .routes(routes!(set_agent_chat_pick))
        .routes(routes!(list_chat_accounts))
        .routes(routes!(create_chat_link_code))
        .routes(routes!(unlink_chat_account))
}

/// An agent's bots, and whether the signed-in person picked the agent to talk to on their linked
/// accounts.
#[derive(Serialize, ToSchema)]
pub(super) struct AgentChannels {
    pub channels: Vec<Channel>,
    pub picked: bool,
}

/// A bot's tokens. They are checked with the platform before they are stored, and never returned.
#[derive(Deserialize, ToSchema)]
pub(super) struct SetChannelRequest {
    /// Telegram: the token from `@BotFather`. Discord: the bot token. Slack: the bot token
    /// (`xoxb-…`).
    pub token: String,
    /// Slack only: an app-level token (`xapp-…`) with `connections:write`, for Socket Mode.
    pub app_token: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(super) struct ChatPick {
    pub picked: bool,
}

/// A one-time code that links the chat account which sends it to an agent's bot.
#[derive(Serialize, ToSchema)]
pub(super) struct ChatLinkCode {
    /// Shown as `XXXX-XXXX`. Send it as is, as `link XXXX-XXXX`, or as `/start XXXXXXXX`.
    pub code: String,
    pub expires_at: i64,
}

/// The agent's bots on Telegram, Discord and Slack.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/channels",
    tag = "channels",
    operation_id = "listAgentChannels",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = AgentChannels), (status = NOT_FOUND, body = Problem))
)]
async fn list_agent_channels(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AgentChannels>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(AgentChannels {
        channels: state.channels.list(&agent.id).await?,
        picked: super::picked(&state.db, &current.user.id, &agent.id).await?,
    }))
}

/// Gives the agent a bot on `kind`, or new tokens for it. The tokens are checked with the
/// platform first; the bot then connects in the background.
#[utoipa::path(
    put,
    path = "/api/v1/agents/{id}/channels/{kind}",
    tag = "channels",
    operation_id = "setAgentChannel",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("kind" = ChannelKind, Path),
    ),
    request_body = SetChannelRequest,
    responses(
        (status = OK, body = Channel),
        (status = BAD_REQUEST, body = Problem, description = "The platform refused the tokens"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The bot already answers for another agent"),
    )
)]
async fn set_agent_channel(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, kind)): Path<(String, String)>,
    Json(body): Json<SetChannelRequest>,
) -> ApiResult<Json<Channel>> {
    let kind = ChannelKind::parse(&kind).ok_or(ApiError::NotFound)?;
    let agent = top_level(&state, &current, &id).await?;
    let credentials = Credentials {
        token: body.token.trim().to_owned(),
        app_token: body
            .app_token
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty()),
    };
    Ok(Json(state.channels.put(&agent, kind, credentials).await?))
}

/// Disconnects the agent's bot on `kind` and forgets its tokens.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}/channels/{kind}",
    tag = "channels",
    operation_id = "deleteAgentChannel",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("kind" = ChannelKind, Path),
    ),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn delete_agent_channel(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, kind)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let kind = ChannelKind::parse(&kind).ok_or(ApiError::NotFound)?;
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    if state.channels.delete(&agent.id, kind).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Picks the agent for the signed-in person: its bots answer their linked accounts. Unpicked
/// agents' bots tell them to pick the agent first.
#[utoipa::path(
    put,
    path = "/api/v1/agents/{id}/chat-pick",
    tag = "channels",
    operation_id = "setAgentChatPick",
    params(("id" = String, Path, description = "Agent id")),
    request_body = ChatPick,
    responses((status = OK, body = ChatPick), (status = NOT_FOUND, body = Problem))
)]
async fn set_agent_chat_pick(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<ChatPick>,
) -> ApiResult<Json<ChatPick>> {
    let agent = top_level(&state, &current, &id).await?;
    super::set_pick(&state.db, &current.user.id, &agent.id, body.picked).await?;
    Ok(Json(body))
}

/// The signed-in person's linked chat accounts.
#[utoipa::path(
    get,
    path = "/api/v1/chat-accounts",
    tag = "channels",
    operation_id = "listChatAccounts",
    responses((status = OK, body = Vec<ChatAccount>))
)]
async fn list_chat_accounts(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<Json<Vec<ChatAccount>>> {
    Ok(Json(super::accounts(&state.db, &current.user.id).await?))
}

/// A one-time code, valid for 10 minutes, that links the account which sends it to any agent's
/// bot. Making a new one cancels the last.
#[utoipa::path(
    post,
    path = "/api/v1/chat-accounts/link-code",
    tag = "channels",
    operation_id = "createChatLinkCode",
    responses((status = CREATED, body = ChatLinkCode))
)]
async fn create_chat_link_code(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<(StatusCode, Json<ChatLinkCode>)> {
    let (code, expires_at) = super::new_link_code(&state.db, &current.user.id).await?;
    Ok((StatusCode::CREATED, Json(ChatLinkCode { code, expires_at })))
}

/// Unlinks the signed-in person's account on `kind`. Bots stop answering it.
#[utoipa::path(
    delete,
    path = "/api/v1/chat-accounts/{kind}",
    tag = "channels",
    operation_id = "unlinkChatAccount",
    params(("kind" = ChannelKind, Path)),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn unlink_chat_account(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(kind): Path<String>,
) -> ApiResult<StatusCode> {
    let kind = ChannelKind::parse(&kind).ok_or(ApiError::NotFound)?;
    if super::unlink(&state.db, &current.user.id, kind).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

/// The agent, refusing sub-agents: people talk to the agents they made.
async fn top_level(state: &AppState, current: &CurrentUser, id: &str) -> ApiResult<AgentRecord> {
    let agent = crate::agents::get_for(&state.db, current, id).await?;
    if agent.subtask.is_some() {
        return Err(ApiError::BadRequest(
            "subagent",
            "Sub-agents cannot have chat apps.".into(),
        ));
    }
    Ok(agent)
}
