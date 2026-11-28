use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Redirect, Response};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{
    BOAT_CALLBACK_PATH, BoatCallback, Computer, ComputerProviderInfo, ComputerProviderKind,
    NewComputer, Screen,
};
use crate::agents::{self, AgentRecord, DesiredState};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_computer_providers))
        .routes(routes!(set_default_computer_provider))
        .routes(routes!(connect_computer_provider))
        .routes(routes!(disconnect_computer_provider))
        .routes(routes!(start_computer_provider_sign_in))
        .routes(routes!(computer_provider_oauth_callback))
        .routes(routes!(
            get_computer,
            create_computer,
            update_computer,
            delete_computer
        ))
        .routes(routes!(wake_computer))
        .routes(routes!(sleep_computer))
        .routes(routes!(computer_screen))
        .routes(routes!(open_computer_desktop))
}

#[derive(Serialize, ToSchema)]
pub(super) struct ComputerResponse {
    /// `null` when the agent has no computer.
    pub computer: Option<Computer>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateComputerRequest {
    /// Defaults to the person's default provider.
    pub provider: Option<ComputerProviderKind>,
    /// What the box starts from. Defaults to the provider's `default_image`.
    pub image: Option<String>,
    /// Minutes without use before the box sleeps; 0 keeps it awake. Defaults to 15.
    pub auto_sleep_minutes: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SetDefaultComputerProviderRequest {
    pub provider: ComputerProviderKind,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ConnectComputerProviderRequest {
    /// The API key from the provider's account.
    pub key: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct StartComputerProviderSignInResponse {
    /// Open this in the browser. The provider sends the person back to Tuttofare.
    pub authorization_url: String,
}

#[derive(Deserialize)]
pub(super) struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ComputerDesktop {
    /// The provider's viewer of the screen. It carries an access token: open it within 10
    /// minutes, and ask for a new one each time.
    pub url: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateComputerRequest {
    pub auto_sleep_minutes: Option<i64>,
}

/// The providers that can run computers, whether each works for the space right now, and which
/// one its new computers use. boat.dev needs the space's connected key.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/computer-providers",
    tag = "computers",
    operation_id = "listComputerProviders",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, body = Vec<ComputerProviderInfo>),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn list_computer_providers(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<ComputerProviderInfo>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    Ok(Json(state.computers.providers(&space_id).await?))
}

/// Makes a provider the one the space's new computers use. Owners only.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/computer-providers/default",
    tag = "computers",
    operation_id = "setDefaultComputerProvider",
    params(("space_id" = String, Path)),
    request_body = SetDefaultComputerProviderRequest,
    responses(
        (status = OK, body = Vec<ComputerProviderInfo>),
        (status = BAD_REQUEST, body = Problem, description = "The provider is not available"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn set_default_computer_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<SetDefaultComputerProviderRequest>,
) -> ApiResult<Json<Vec<ComputerProviderInfo>>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(
        state
            .computers
            .set_default_provider(&space_id, body.provider)
            .await?,
    ))
}

/// Connects the space's account on a provider that runs computers on it (boat.dev) with an API
/// key, in place of any sign-in. The key is checked with the provider, stored encrypted, and never
/// given to agents. Owners only.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/computer-providers/{kind}/key",
    tag = "computers",
    operation_id = "connectComputerProvider",
    params(
        ("space_id" = String, Path),
        ("kind" = ComputerProviderKind, Path, description = "The provider"),
    ),
    request_body = ConnectComputerProviderRequest,
    responses(
        (status = OK, body = Vec<ComputerProviderInfo>),
        (status = BAD_REQUEST, body = Problem, description = "The provider takes no key or refused it"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn connect_computer_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, kind)): Path<(String, ComputerProviderKind)>,
    Json(body): Json<ConnectComputerProviderRequest>,
) -> ApiResult<Json<Vec<ComputerProviderInfo>>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(
        state.computers.connect(&space_id, kind, &body.key).await?,
    ))
}

/// Forgets how the space connected a provider: its API key or its sign-in, which is also ended at
/// the provider. Its computers on it stop working until an owner connects again. Owners only.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/computer-providers/{kind}/connection",
    tag = "computers",
    operation_id = "disconnectComputerProvider",
    params(
        ("space_id" = String, Path),
        ("kind" = ComputerProviderKind, Path, description = "The provider"),
    ),
    responses(
        (status = OK, body = Vec<ComputerProviderInfo>),
        (status = BAD_REQUEST, body = Problem, description = "The provider needs no account"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn disconnect_computer_provider(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, kind)): Path<(String, ComputerProviderKind)>,
) -> ApiResult<Json<Vec<ComputerProviderInfo>>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(state.computers.disconnect(&space_id, kind).await?))
}

/// Starts connecting the space's account on a provider by signing in to it (OAuth), for providers
/// whose `sign_in` is true. Send the browser to the returned URL; it comes back to
/// `/api/v1/computer-providers/oauth/callback`, then to Settings → Computers. Owners only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/computer-providers/{kind}/sign-in",
    tag = "computers",
    operation_id = "startComputerProviderSignIn",
    params(
        ("space_id" = String, Path),
        ("kind" = ComputerProviderKind, Path, description = "The provider"),
    ),
    responses(
        (status = OK, body = StartComputerProviderSignInResponse),
        (status = BAD_REQUEST, body = Problem, description = "The provider or this server offers no sign-in, or it could not start"),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn start_computer_provider_sign_in(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, kind)): Path<(String, ComputerProviderKind)>,
) -> ApiResult<Json<StartComputerProviderSignInResponse>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    let redirect_uri = format!("{}{BOAT_CALLBACK_PATH}", state.config.origin);
    let authorization_url = state
        .computers
        .start_sign_in(&current.user.id, &space_id, kind, redirect_uri)
        .await?;
    Ok(Json(StartComputerProviderSignInResponse {
        authorization_url,
    }))
}

/// Where boat.dev sends the browser after a sign-in. Redirects to Settings → Computers with
/// `connected=boat`, or with `error=<message>`.
#[utoipa::path(
    get,
    path = "/api/v1/computer-providers/oauth/callback",
    tag = "computers",
    operation_id = "computerProviderOAuthCallback",
    params(
        ("state" = Option<String>, Query, description = "The state Tuttofare sent"),
        ("code" = Option<String>, Query, description = "The authorization code"),
        ("iss" = Option<String>, Query, description = "The authorization server (RFC 9207)"),
        ("error" = Option<String>, Query, description = "Why the sign-in failed"),
        ("error_description" = Option<String>, Query),
    ),
    responses((status = SEE_OTHER, description = "To Settings, Computers, or to sign-in"))
)]
async fn computer_provider_oauth_callback(
    State(state): State<AppState>,
    current: Result<CurrentUser, ApiError>,
    Query(query): Query<CallbackQuery>,
) -> Redirect {
    // The cookie is `SameSite=Lax`, so it comes along on this top-level navigation. A sign-in only
    // completes for the person who started it.
    let Ok(current) = current else {
        return Redirect::to("/login");
    };
    let callback = BoatCallback {
        state: query.state,
        code: query.code,
        iss: query.iss,
        error: query.error,
        error_description: query.error_description,
    };
    match state
        .computers
        .finish_sign_in(&current.user.id, callback)
        .await
    {
        Ok(space) => Redirect::to(&computers_page(Some(&space), &[("connected", "boat")])),
        Err((space, message)) => {
            Redirect::to(&computers_page(space.as_deref(), &[("error", &message)]))
        }
    }
}

/// The web app's Settings → Computers page of `space` (or of the space last open, when unknown)
/// with `params` in its query.
#[expect(clippy::expect_used, reason = "a literal URL, which always parses")]
fn computers_page(space: Option<&str>, params: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://tuttofare.invalid/").expect("a valid URL");
    {
        let mut segments = url
            .path_segments_mut()
            .expect("an http URL has path segments");
        segments.clear();
        if let Some(space) = space {
            segments.extend(["s", space]);
        }
        segments.extend(["settings", "computers"]);
    }
    url.query_pairs_mut().extend_pairs(params);
    format!("{}?{}", url.path(), url.query().unwrap_or_default())
}

/// The agent's computer, if it has one.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/computer",
    tag = "computers",
    operation_id = "getComputer",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = ComputerResponse), (status = NOT_FOUND, body = Problem))
)]
async fn get_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ComputerResponse>> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(ComputerResponse {
        computer: state.computers.get(&agent.id).await?,
    }))
}

/// Gives the agent a Linux computer. It starts asleep and wakes when first used. A running agent
/// restarts to get its computer tools.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer",
    tag = "computers",
    operation_id = "createComputer",
    params(("id" = String, Path, description = "Agent id")),
    request_body = CreateComputerRequest,
    responses(
        (status = CREATED, body = Computer),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent already has a computer"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider is not available"),
    )
)]
async fn create_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<CreateComputerRequest>,
) -> ApiResult<(StatusCode, Json<Computer>)> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let provider = match body.provider {
        Some(provider) => provider,
        None => state.computers.default_provider(&agent.space_id).await?,
    };
    let new = NewComputer {
        provider,
        image: body
            .image
            .as_deref()
            .map(super::validate_image)
            .transpose()?,
        auto_sleep_minutes: super::validate_auto_sleep(
            body.auto_sleep_minutes
                .unwrap_or(super::DEFAULT_AUTO_SLEEP_MINUTES),
        )?,
    };
    let info = state
        .computers
        .provider_info(new.provider, &agent.space_id)
        .await?;
    if !info.available {
        return Err(ApiError::Unavailable(
            "computer_unavailable",
            format!(
                "{} is not available: {}",
                info.name,
                info.detail.unwrap_or_default()
            ),
        ));
    }
    let computer = state.computers.create(&agent.id, new).await?;
    restart_if_running(&state, &agent).await;
    Ok((StatusCode::CREATED, Json(computer)))
}

/// Changes the computer's settings.
#[utoipa::path(
    patch,
    path = "/api/v1/agents/{id}/computer",
    tag = "computers",
    operation_id = "updateComputer",
    params(("id" = String, Path, description = "Agent id")),
    request_body = UpdateComputerRequest,
    responses(
        (status = OK, body = Computer),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent has no computer"),
    )
)]
async fn update_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateComputerRequest>,
) -> ApiResult<Json<Computer>> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let computer = match body.auto_sleep_minutes {
        Some(minutes) => {
            let minutes = super::validate_auto_sleep(minutes)?;
            state.computers.set_auto_sleep(&agent.id, minutes).await?
        }
        None => state
            .computers
            .get(&agent.id)
            .await?
            .ok_or_else(super::no_computer)?,
    };
    Ok(Json(computer))
}

/// Deletes the computer with everything on it. A running agent restarts without its computer
/// tools.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}/computer",
    tag = "computers",
    operation_id = "deleteComputer",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = Problem),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider could not remove the box"),
    )
)]
async fn delete_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    if state.computers.has(&agent.id).await? {
        state.computers.destroy(&agent.id).await?;
        restart_if_running(&state, &agent).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Wakes the computer, creating the box on first use. It goes back to sleep after
/// `auto_sleep_minutes` without use.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/wake",
    tag = "computers",
    operation_id = "wakeComputer",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = OK, body = Computer),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent has no computer"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider failed"),
    )
)]
async fn wake_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Computer>> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(state.computers.wake(&agent.id).await?))
}

/// Puts the computer to sleep. Its files are kept; running programs stop.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/sleep",
    tag = "computers",
    operation_id = "sleepComputer",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = OK, body = Computer),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The agent has no computer"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider failed"),
    )
)]
async fn sleep_computer(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Computer>> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(state.computers.sleep(&agent.id).await?))
}

/// The computer's screen as a WebSocket carrying VNC (RFB 3.8) in binary messages, for a viewer
/// such as noVNC. Wakes the computer, which stays awake while the screen is open. Whoever holds
/// the socket sees the screen and can use its keyboard and mouse; a viewer decides whether to send
/// input. Answers 409 `no_screen` before upgrading when the image has no desktop.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/computer/screen",
    tag = "computers",
    operation_id = "computerScreen",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = SWITCHING_PROTOCOLS, description = "The WebSocket"),
        (status = FORBIDDEN, body = Problem, description = "Opened from another site"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, or one without a screen"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider failed"),
    )
)]
async fn computer_screen(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    // A page on another site can open a WebSocket here with the person's cookie; the app's
    // cross-origin guard only covers writes.
    let foreign = headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes() != state.config.origin.as_bytes());
    if foreign {
        return Err(ApiError::Forbidden);
    }
    let agent = agents::get_for(&state.db, &current, &id).await?;
    let screen = state.computers.screen(&agent.id).await?;
    Ok(upgrade
        .protocols(["binary"])
        .on_upgrade(move |socket| relay(socket, screen)))
}

/// A fresh URL of the computer's screen in its provider's own viewer, for computers whose `screen`
/// is `embed` (boat.dev). Wakes the computer. The viewer does not keep it awake: wake it again
/// while the viewer is open.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/computer/desktop",
    tag = "computers",
    operation_id = "openComputerDesktop",
    params(("id" = String, Path, description = "Agent id")),
    responses(
        (status = OK, body = ComputerDesktop),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "No computer, or one shown over VNC"),
        (status = SERVICE_UNAVAILABLE, body = Problem, description = "The provider failed"),
    )
)]
async fn open_computer_desktop(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ComputerDesktop>> {
    let agent = agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(ComputerDesktop {
        url: state.computers.desktop_url(&agent.id).await?,
    }))
}

/// Copies VNC bytes both ways until either side closes.
async fn relay(socket: WebSocket, mut screen: Screen) {
    let (mut sender, mut receiver) = socket.split();
    let input = &mut screen.attached.input;
    let output = &mut screen.attached.output;
    let to_box = async {
        while let Some(Ok(message)) = receiver.next().await {
            let bytes = match message {
                Message::Binary(bytes) => bytes,
                Message::Text(text) => text.into(),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if input.write_all(&bytes).await.is_err() || input.flush().await.is_err() {
                break;
            }
        }
    };
    let to_viewer = async {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match output.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let chunk = buffer.get(..read).unwrap_or_default().to_vec();
                    if sender.send(Message::Binary(chunk.into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        if let Err(error) = sender.close().await {
            tracing::debug!(%error, "the screen viewer was already gone");
        }
    };
    tokio::select! {
        () = to_box => {}
        () = to_viewer => {}
    }
    screen.close().await;
}

/// The agent's tools are fixed when pi starts, so a running agent restarts to see a change.
async fn restart_if_running(state: &AppState, agent: &AgentRecord) {
    if agent.desired_state == DesiredState::Running {
        state.agents.restart(&agent.id).await;
    }
}
