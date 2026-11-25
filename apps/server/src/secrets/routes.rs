use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::Secret;
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_secrets))
        .routes(routes!(put_secret, delete_secret))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PutSecretRequest {
    pub value: String,
}

/// The space's secrets. Values are never returned. Owners only.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/secrets",
    tag = "secrets",
    operation_id = "listSecrets",
    params(("space_id" = String, Path)),
    responses(
        (status = OK, body = Vec<Secret>),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn list_secrets(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<Secret>>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    Ok(Json(super::list(&state.db, &space_id).await?))
}

/// Creates or replaces a secret of the space. Running agents see the new value after a restart.
/// Owners only.
#[utoipa::path(
    put,
    path = "/api/v1/spaces/{space_id}/secrets/{name}",
    tag = "secrets",
    operation_id = "putSecret",
    params(
        ("space_id" = String, Path),
        ("name" = String, Path, description = "Environment variable name, such as ANTHROPIC_API_KEY"),
    ),
    request_body = PutSecretRequest,
    responses(
        (status = OK, body = Secret),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn put_secret(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, name)): Path<(String, String)>,
    Json(body): Json<PutSecretRequest>,
) -> ApiResult<Json<Secret>> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    super::validate_name(&name)?;
    if body.value.is_empty() || body.value.len() > 16 * 1024 {
        return Err(ApiError::BadRequest(
            "invalid_secret_value",
            "Enter a value of 1 byte to 16 KiB.".into(),
        ));
    }
    let secret = super::put(&state.db, &state.cipher, &space_id, &name, &body.value).await?;
    Ok(Json(secret))
}

/// Deletes a secret of the space. Owners only.
#[utoipa::path(
    delete,
    path = "/api/v1/spaces/{space_id}/secrets/{name}",
    tag = "secrets",
    operation_id = "deleteSecret",
    params(
        ("space_id" = String, Path),
        ("name" = String, Path, description = "Environment variable name"),
    ),
    responses(
        (status = NO_CONTENT),
        (status = BAD_REQUEST, body = Problem),
        (status = FORBIDDEN, body = Problem),
        (status = NOT_FOUND, body = Problem)
    )
)]
async fn delete_secret(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((space_id, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    crate::spaces::require_owner(&state.db, &current, &space_id).await?;
    super::validate_name(&name)?;
    if super::delete(&state.db, &space_id, &name).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}
