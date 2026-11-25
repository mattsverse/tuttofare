//! Invite links: how people join a space, creating their account if they have none.
//!
//! A link carries a 32-byte random token; the database keeps only its SHA-256. A link works once
//! and for [`INVITE_TTL_MS`]. Tokens travel in request bodies and query strings, which request logs
//! leave out.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{Space, SpaceRole};
use crate::app::AppState;
use crate::auth::{CurrentUser, hash_token, new_token};
use crate::db::Db;
use crate::error::{ApiError, ApiResult, Problem};
use crate::time::now_millis;

/// How long an invite link works: 7 days.
pub(crate) const INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_space_invites, create_space_invite))
        .routes(routes!(revoke_space_invite))
        .routes(routes!(preview_invite))
        .routes(routes!(accept_invite))
}

/// An invite link that has not been used yet. The link itself is shown only once, on creation.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub(super) struct SpaceInvite {
    pub id: String,
    #[sqlx(try_from = "String")]
    pub role: SpaceRole,
    /// The name of whoever made it, if they still have an account.
    pub created_by: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Serialize, ToSchema)]
pub(super) struct CreatedSpaceInvite {
    pub invite: SpaceInvite,
    /// The link to send. It contains the token and is not shown again.
    pub url: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateSpaceInviteRequest {
    /// The role the person gets on joining. Defaults to member.
    #[serde(default)]
    pub role: Option<SpaceRole>,
}

#[derive(Deserialize)]
pub(super) struct PreviewInviteQuery {
    pub token: String,
}

/// What an invite link leads to, shown before someone accepts it.
#[derive(Serialize, ToSchema)]
pub(super) struct InvitePreview {
    pub space_name: String,
    pub role: SpaceRole,
    /// The name of whoever made it, if they still have an account.
    pub invited_by: Option<String>,
    pub expires_at: i64,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct AcceptInviteRequest {
    pub token: String,
}

/// Checks that `token` is an unused, unexpired invite, without using it up.
pub(crate) async fn check(db: &Db, token: &str) -> ApiResult<()> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT id FROM space_invites WHERE token_hash = $1 AND expires_at > $2",
    )
    .bind(hash_token(token))
    .bind(now_millis())
    .fetch_optional(db.pool())
    .await?;
    found.map(drop).ok_or_else(invalid)
}

/// Uses up the invite behind `token` and adds `user_id` to its space. Someone who already belongs
/// to it keeps their role.
pub(crate) async fn redeem(db: &Db, token: &str, user_id: &str) -> ApiResult<Space> {
    // Deleting first makes the link single-use even when two people race for it.
    let row: Option<(String, String)> = sqlx::query_as(
        "DELETE FROM space_invites WHERE token_hash = $1 AND expires_at > $2 \
         RETURNING space_id, role",
    )
    .bind(hash_token(token))
    .bind(now_millis())
    .fetch_optional(db.pool())
    .await?;
    let (space_id, role) = row.ok_or_else(invalid)?;
    super::add_member(db, &space_id, user_id, SpaceRole::parse(&role)).await?;
    super::get_for(db, user_id, &space_id).await
}

fn invalid() -> ApiError {
    ApiError::BadRequest(
        "invalid_invite",
        "This invite link is not valid. It may have expired or been used already; ask for a new one."
            .into(),
    )
}

/// The space's unused invites. Owners only.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/invites",
    tag = "spaces",
    operation_id = "listSpaceInvites",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, body = Vec<SpaceInvite>),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn list_space_invites(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<SpaceInvite>>> {
    super::require_owner(&state.db, &current, &space_id).await?;
    let invites: Vec<SpaceInvite> = sqlx::query_as(
        "SELECT i.id, i.role, u.name AS created_by, i.created_at, i.expires_at \
         FROM space_invites i LEFT JOIN users u ON u.id = i.created_by \
         WHERE i.space_id = $1 AND i.expires_at > $2 ORDER BY i.created_at DESC",
    )
    .bind(&space_id)
    .bind(now_millis())
    .fetch_all(state.db.pool())
    .await?;
    Ok(Json(invites))
}

/// Makes a one-time invite link to the space. Owners only.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/invites",
    tag = "spaces",
    operation_id = "createSpaceInvite",
    params(("space_id" = String, Path)),
    request_body = CreateSpaceInviteRequest,
    responses(
        (status = CREATED, body = CreatedSpaceInvite),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn create_space_invite(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<CreateSpaceInviteRequest>,
) -> ApiResult<(StatusCode, Json<CreatedSpaceInvite>)> {
    super::require_owner(&state.db, &current, &space_id).await?;
    let now = now_millis();
    sqlx::query("DELETE FROM space_invites WHERE expires_at <= $1")
        .bind(now)
        .execute(state.db.pool())
        .await?;
    let token = new_token();
    let invite = SpaceInvite {
        id: uuid::Uuid::now_v7().to_string(),
        role: body.role.unwrap_or(SpaceRole::Member),
        created_by: Some(current.user.name.clone()),
        created_at: now,
        expires_at: now + INVITE_TTL_MS,
    };
    sqlx::query(
        "INSERT INTO space_invites (id, space_id, role, token_hash, created_by, created_at, \
         expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&invite.id)
    .bind(&space_id)
    .bind(invite.role.as_str())
    .bind(hash_token(&token))
    .bind(&current.user.id)
    .bind(invite.created_at)
    .bind(invite.expires_at)
    .execute(state.db.pool())
    .await?;
    let url = format!("{}/invite?token={token}", state.config.origin);
    Ok((
        StatusCode::CREATED,
        Json(CreatedSpaceInvite { invite, url }),
    ))
}

/// Revokes an unused invite link. Owners only.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/invites/{id}",
    tag = "spaces",
    operation_id = "revokeSpaceInvite",
    params(("space_id" = String, Path), ("id" = String, Path)),
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn revoke_space_invite(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    super::require_owner(&state.db, &current, &space_id).await?;
    let result = sqlx::query("DELETE FROM space_invites WHERE id = $1 AND space_id = $2")
        .bind(&id)
        .bind(&space_id)
        .execute(state.db.pool())
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// What an invite link leads to. Needs no sign-in: the token is the credential.
#[utoipa::path(
    get,
    path = "/api/v1/invites/preview",
    tag = "spaces",
    operation_id = "previewInvite",
    params(("token" = String, Query, description = "The token from the invite link")),
    responses((status = OK, body = InvitePreview), (status = BAD_REQUEST, body = Problem))
)]
async fn preview_invite(
    State(state): State<AppState>,
    Query(query): Query<PreviewInviteQuery>,
) -> ApiResult<Json<InvitePreview>> {
    let row: Option<(String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT s.name, i.role, u.name, i.expires_at FROM space_invites i \
         JOIN spaces s ON s.id = i.space_id LEFT JOIN users u ON u.id = i.created_by \
         WHERE i.token_hash = $1 AND i.expires_at > $2",
    )
    .bind(hash_token(&query.token))
    .bind(now_millis())
    .fetch_optional(state.db.pool())
    .await?;
    let (space_name, role, invited_by, expires_at) = row.ok_or_else(invalid)?;
    Ok(Json(InvitePreview {
        space_name,
        role: SpaceRole::parse(&role),
        invited_by,
        expires_at,
    }))
}

/// Joins the space of an invite link as the signed-in person. To join without an account, use
/// `POST /api/v1/auth/sign-up`.
#[utoipa::path(
    post,
    path = "/api/v1/invites/accept",
    tag = "spaces",
    operation_id = "acceptInvite",
    request_body = AcceptInviteRequest,
    responses((status = OK, body = Space), (status = BAD_REQUEST, body = Problem))
)]
async fn accept_invite(
    State(state): State<AppState>,
    current: CurrentUser,
    Json(body): Json<AcceptInviteRequest>,
) -> ApiResult<Json<Space>> {
    Ok(Json(
        redeem(&state.db, &body.token, &current.user.id).await?,
    ))
}
