use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{Space, SpaceRole};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};
use crate::time::now_millis;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_spaces, create_space))
        .routes(routes!(get_space, update_space, delete_space))
        .routes(routes!(list_space_members))
        .routes(routes!(update_space_member, remove_space_member))
        .merge(super::invites::router())
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SpaceRequest {
    pub name: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateSpaceMemberRequest {
    pub role: SpaceRole,
}

/// Someone who belongs to a space.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub(super) struct SpaceMember {
    pub user_id: String,
    pub name: String,
    pub email: String,
    #[sqlx(try_from = "String")]
    pub role: SpaceRole,
    /// When they joined, in epoch milliseconds.
    pub joined_at: i64,
}

impl From<String> for SpaceRole {
    fn from(value: String) -> Self {
        Self::parse(&value)
    }
}

/// The spaces the signed-in person belongs to.
#[utoipa::path(
    get,
    path = "/api/v1/spaces",
    tag = "spaces",
    operation_id = "listSpaces",
    responses((status = OK, body = Vec<Space>))
)]
async fn list_spaces(
    State(state): State<AppState>,
    current: CurrentUser,
) -> ApiResult<Json<Vec<Space>>> {
    Ok(Json(super::list_for(&state.db, &current.user.id).await?))
}

/// Makes a space with the signed-in person as its owner.
#[utoipa::path(
    post,
    path = "/api/v1/spaces",
    tag = "spaces",
    operation_id = "createSpace",
    request_body = SpaceRequest,
    responses((status = CREATED, body = Space), (status = BAD_REQUEST, body = Problem))
)]
async fn create_space(
    State(state): State<AppState>,
    current: CurrentUser,
    Json(body): Json<SpaceRequest>,
) -> ApiResult<(StatusCode, Json<Space>)> {
    let name = super::validate_name(&body.name)?;
    let space = super::create(&state.db, &name, &current.user.id).await?;
    Ok((StatusCode::CREATED, Json(space)))
}

/// One of the signed-in person's spaces.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}",
    tag = "spaces",
    operation_id = "getSpace",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Space), (status = NOT_FOUND, body = Problem))
)]
async fn get_space(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Space>> {
    Ok(Json(
        super::get_for(&state.db, &current.user.id, &space_id).await?,
    ))
}

/// Renames a space. Owners only.
#[utoipa::path(
    patch,
    path = "/api/v1/spaces/{space_id}",
    tag = "spaces",
    operation_id = "updateSpace",
    params(("space_id" = String, Path)),
    request_body = SpaceRequest,
    responses(
        (status = OK, body = Space),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn update_space(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<SpaceRequest>,
) -> ApiResult<Json<Space>> {
    super::require_owner(&state.db, &current, &space_id).await?;
    let name = super::validate_name(&body.name)?;
    sqlx::query("UPDATE spaces SET name = $1, updated_at = $2 WHERE id = $3")
        .bind(&name)
        .bind(now_millis())
        .bind(&space_id)
        .execute(state.db.pool())
        .await?;
    Ok(Json(
        super::get_for(&state.db, &current.user.id, &space_id).await?,
    ))
}

/// Deletes a space with its connectors, secrets, providers and invites. Owners only. A space
/// with agents cannot be deleted: delete them first, so their processes and computers go too.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}",
    tag = "spaces",
    operation_id = "deleteSpace",
    params(("space_id" = String, Path)),
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The space still has agents"),
    )
)]
async fn delete_space(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<StatusCode> {
    super::require_owner(&state.db, &current, &space_id).await?;
    if super::has_agents(&state.db, &space_id).await? {
        return Err(ApiError::Conflict(
            "space_has_agents",
            "Delete the space's agents first.".into(),
        ));
    }
    sqlx::query("DELETE FROM spaces WHERE id = $1")
        .bind(&space_id)
        .execute(state.db.pool())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Everyone in the space.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/members",
    tag = "spaces",
    operation_id = "listSpaceMembers",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<SpaceMember>), (status = NOT_FOUND, body = Problem))
)]
async fn list_space_members(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<SpaceMember>>> {
    super::require_member(&state.db, &current, &space_id).await?;
    let members: Vec<SpaceMember> = sqlx::query_as(
        "SELECT u.id AS user_id, u.name, u.email, m.role, m.created_at AS joined_at \
         FROM space_members m JOIN users u ON u.id = m.user_id \
         WHERE m.space_id = $1 ORDER BY m.created_at",
    )
    .bind(&space_id)
    .fetch_all(state.db.pool())
    .await?;
    Ok(Json(members))
}

/// Changes someone's role. Owners only; the last owner cannot step down.
#[utoipa::path(
    patch,
    path = "/api/v1/spaces/{space_id}/members/{user_id}",
    tag = "spaces",
    operation_id = "updateSpaceMember",
    params(("space_id" = String, Path), ("user_id" = String, Path)),
    request_body = UpdateSpaceMemberRequest,
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "They are the last owner"),
    )
)]
async fn update_space_member(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, user_id)): Path<(String, String)>,
    Json(body): Json<UpdateSpaceMemberRequest>,
) -> ApiResult<StatusCode> {
    super::require_owner(&state.db, &current, &space_id).await?;
    if super::role(&state.db, &user_id, &space_id).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    if body.role != SpaceRole::Owner {
        super::keep_an_owner(&state.db, &space_id, &user_id).await?;
    }
    sqlx::query("UPDATE space_members SET role = $1 WHERE space_id = $2 AND user_id = $3")
        .bind(body.role.as_str())
        .bind(&space_id)
        .bind(&user_id)
        .execute(state.db.pool())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes someone from the space. Owners can remove anyone; anyone can leave. The last owner
/// cannot. What they made stays in the space.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/members/{user_id}",
    tag = "spaces",
    operation_id = "removeSpaceMember",
    params(("space_id" = String, Path), ("user_id" = String, Path)),
    responses(
        (status = NO_CONTENT),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "They are the last owner"),
    )
)]
async fn remove_space_member(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, user_id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    if user_id == current.user.id {
        super::require_member(&state.db, &current, &space_id).await?;
    } else {
        super::require_owner(&state.db, &current, &space_id).await?;
    }
    super::keep_an_owner(&state.db, &space_id, &user_id).await?;
    let result = sqlx::query("DELETE FROM space_members WHERE space_id = $1 AND user_id = $2")
        .bind(&space_id)
        .bind(&user_id)
        .execute(state.db.pool())
        .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}
