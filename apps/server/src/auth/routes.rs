use axum::Json;
use axum::extract::{Path, State};
use axum::http::header::{SET_COOKIE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::repo::{self, Role, SessionInfo, User};
use super::{CurrentUser, cookie_name, hash_token, new_token, password};
use crate::app::AppState;
use crate::error::{ApiError, ApiResult, Problem};

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(setup_status, complete_setup))
        .routes(routes!(sign_up))
        .routes(routes!(login))
        .routes(routes!(logout))
        .routes(routes!(me))
        .routes(routes!(list_sessions))
        .routes(routes!(revoke_session))
}

/// How the new session reaches the client.
#[derive(Debug, Default, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum TokenDelivery {
    /// An `HttpOnly` cookie, for browsers. The response has no token.
    #[default]
    Cookie,
    /// The token in the response body, for CLIs and scripts that send `Authorization: Bearer`.
    Token,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SessionResponse {
    pub user: User,
    /// Present only when the request asked for `delivery: "token"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SetupStatus {
    /// True until the first admin account exists.
    pub required: bool,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SetupRequest {
    /// The one-time token from the setup link the server printed at start.
    pub token: String,
    pub email: String,
    pub name: String,
    pub password: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SignUpRequest {
    /// The token of the invite link that lets this person in.
    pub invite_token: String,
    pub email: String,
    pub name: String,
    pub password: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct LoginRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub delivery: TokenDelivery,
}

/// Whether first-run setup is still needed.
#[utoipa::path(
    get,
    path = "/api/v1/auth/setup",
    tag = "auth",
    operation_id = "getSetupStatus",
    responses((status = OK, body = SetupStatus))
)]
async fn setup_status(State(state): State<AppState>) -> ApiResult<Json<SetupStatus>> {
    Ok(Json(SetupStatus {
        required: state.setup.is_open() && repo::user_count(&state.db).await? == 0,
    }))
}

/// Creates the first admin account and signs it in.
#[utoipa::path(
    post,
    path = "/api/v1/auth/setup",
    tag = "auth",
    operation_id = "completeSetup",
    request_body = SetupRequest,
    responses(
        (status = OK, body = SessionResponse),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem, description = "Setup is done or the token is wrong"),
    )
)]
async fn complete_setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SetupRequest>,
) -> ApiResult<Response> {
    let email = repo::normalize_email(&body.email)?;
    let name = validate_name(&body.name)?;
    password::validate(&body.password)?;
    if !state.setup.take(&body.token) {
        return Err(ApiError::Forbidden);
    }
    let result = async {
        if repo::user_count(&state.db).await? > 0 {
            return Err(ApiError::Forbidden);
        }
        let hash = password::hash(body.password).await?;
        let user = repo::create_user(&state.db, &email, &name, &hash, Role::Admin).await?;
        crate::spaces::create(&state.db, crate::spaces::PERSONAL_SPACE_NAME, &user.id).await?;
        Ok(user)
    }
    .await;
    match result {
        Ok(user) => start_session(&state, &headers, user, TokenDelivery::Cookie).await,
        Err(error) => {
            if !matches!(error, ApiError::Forbidden) {
                state.setup.restore(body.token);
            }
            Err(error)
        }
    }
}

/// Creates an account with an invite link, joins the link's space and signs in.
#[utoipa::path(
    post,
    path = "/api/v1/auth/sign-up",
    tag = "auth",
    operation_id = "signUp",
    request_body = SignUpRequest,
    responses(
        (status = OK, body = SessionResponse),
        (status = BAD_REQUEST, body = Problem, description = "Invalid input or invite"),
        (status = CONFLICT, body = Problem, description = "The email is already in use"),
    )
)]
async fn sign_up(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SignUpRequest>,
) -> ApiResult<Response> {
    let email = repo::normalize_email(&body.email)?;
    let name = validate_name(&body.name)?;
    password::validate(&body.password)?;
    crate::spaces::invites::check(&state.db, &body.invite_token).await?;
    let hash = password::hash(body.password).await?;
    let user = repo::create_user(&state.db, &email, &name, &hash, Role::Member).await?;
    // Someone else may have used the link since it was checked: then the account goes too.
    if let Err(error) =
        crate::spaces::invites::redeem(&state.db, &body.invite_token, &user.id).await
    {
        repo::delete_user(&state.db, &user.id).await?;
        return Err(error);
    }
    start_session(&state, &headers, user, TokenDelivery::Cookie).await
}

/// Signs in with email and password.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    operation_id = "login",
    request_body = LoginRequest,
    responses(
        (status = OK, body = SessionResponse),
        (status = UNAUTHORIZED, body = Problem, description = "Wrong email or password"),
    )
)]
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> ApiResult<Response> {
    let email = body.email.trim().to_lowercase();
    let (user_id, stored) = repo::credentials(&state.db, &email).await?.unzip();
    if !password::verify(body.password, stored).await? {
        return Err(ApiError::Unauthenticated);
    }
    // `verify` only accepts a password when the user exists.
    let Some(user_id) = user_id else {
        return Err(ApiError::Unauthenticated);
    };
    let user = repo::user_by_id(&state.db, &user_id).await?;
    start_session(&state, &headers, user, body.delivery).await
}

/// Ends the current session.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    tag = "auth",
    operation_id = "logout",
    responses((status = NO_CONTENT))
)]
async fn logout(State(state): State<AppState>, current: CurrentUser) -> ApiResult<Response> {
    repo::delete_session(&state.db, &current.user.id, &current.session_id).await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(SET_COOKIE, session_cookie(&state, "", 0));
    Ok(response)
}

/// The signed-in user.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    operation_id = "getMe",
    responses(
        (status = OK, body = User),
        (status = UNAUTHORIZED, body = Problem),
    )
)]
async fn me(current: CurrentUser) -> Json<User> {
    Json(current.user)
}

/// The signed-in user's active sessions.
#[utoipa::path(
    get,
    path = "/api/v1/auth/sessions",
    tag = "auth",
    operation_id = "listSessions",
    responses((status = OK, body = Vec<SessionInfo>))
)]
async fn list_sessions(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<Json<Vec<SessionInfo>>> {
    Ok(Json(repo::list_sessions(&state.db, &current).await?))
}

/// Signs out one of the user's sessions.
#[utoipa::path(
    delete,
    path = "/api/v1/auth/sessions/{id}",
    tag = "auth",
    operation_id = "revokeSession",
    params(("id" = String, Path, description = "Session id")),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn revoke_session(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if repo::delete_session(&state.db, &current.user.id, &id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    Ok(name.to_owned())
}

pub(super) async fn start_session(
    state: &AppState,
    headers: &HeaderMap,
    user: User,
    delivery: TokenDelivery,
) -> ApiResult<Response> {
    let token = new_token();
    let ttl = state.config.session_ttl;
    let user_agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok());
    repo::create_session(
        &state.db,
        &user.id,
        &hash_token(&token),
        user_agent,
        i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX),
    )
    .await?;
    Ok(match delivery {
        TokenDelivery::Cookie => {
            let mut response = Json(SessionResponse { user, token: None }).into_response();
            response
                .headers_mut()
                .insert(SET_COOKIE, session_cookie(state, &token, ttl.as_secs()));
            response
        }
        TokenDelivery::Token => Json(SessionResponse {
            user,
            token: Some(token),
        })
        .into_response(),
    })
}

#[expect(
    clippy::expect_used,
    reason = "the cookie name is a constant and tokens are base64url"
)]
fn session_cookie(state: &AppState, token: &str, max_age: u64) -> HeaderValue {
    let secure = if state.config.secure_cookies() {
        "; Secure"
    } else {
        ""
    };
    let name = cookie_name(&state.config);
    HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"
    ))
    .expect("cookie characters are header-safe")
}
