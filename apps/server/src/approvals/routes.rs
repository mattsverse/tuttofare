use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::Approval;
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_approvals))
        .routes(routes!(approve_approval))
        .routes(routes!(reject_approval))
}

/// The answer to an approval: the request as it ended and, right after approving a new webhook,
/// its URL. The URL holds the secret and is not shown again, to the agent neither.
#[derive(Serialize, ToSchema)]
pub(super) struct ApproveResponse {
    pub approval: Approval,
    pub webhook_url: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct RejectApprovalRequest {
    /// Told to the agent. Up to 2000 characters.
    pub reason: Option<String>,
}

/// Requests of the space's agents waiting for an owner, oldest first.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/approvals",
    tag = "approvals",
    operation_id = "listApprovals",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<Approval>), (status = NOT_FOUND, body = Problem))
)]
async fn list_approvals(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<Approval>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    Ok(Json(super::list_pending(&state.db, &space_id).await?))
}

/// The request and its payload, for an owner of its space to decide.
async fn decidable(
    state: &AppState,
    current: &CurrentUser,
    id: &str,
) -> ApiResult<(Approval, Value)> {
    let (approval, payload) = super::get(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    crate::spaces::require_owner(&state.db, current, &approval.space_id)
        .await
        .map_err(|error| match error {
            ApiError::Forbidden => ApiError::Refused(
                "owners_only",
                "Only an owner of this space can approve or reject this.".into(),
            ),
            other => other,
        })?;
    Ok((approval, payload))
}

/// Approves an agent's request and applies it. A request that can no longer be applied, such as a
/// change to a trigger someone changed since, ends as `failed` with the reason, and nothing changes.
/// The agent is told either way.
#[utoipa::path(
    post,
    path = "/api/v1/approvals/{id}/approve",
    tag = "approvals",
    operation_id = "approveApproval",
    params(("id" = String, Path, description = "Approval id")),
    responses(
        (status = OK, body = ApproveResponse),
        (status = FORBIDDEN, body = Problem, description = "Only owners decide (`owners_only`)"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "It is no longer pending"),
    )
)]
async fn approve_approval(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ApproveResponse>> {
    let (approval, payload) = decidable(&state, &current, &id).await?;
    let approved = super::approve(&state.agents, approval, payload, &current.user).await?;
    Ok(Json(ApproveResponse {
        approval: approved.approval,
        webhook_url: approved
            .webhook_token
            .map(|token| crate::triggers::webhook_url(&state.config, &token)),
    }))
}

/// Rejects an agent's request. Nothing changes; the agent is told, with the reason if given.
#[utoipa::path(
    post,
    path = "/api/v1/approvals/{id}/reject",
    tag = "approvals",
    operation_id = "rejectApproval",
    params(("id" = String, Path, description = "Approval id")),
    request_body = RejectApprovalRequest,
    responses(
        (status = OK, body = Approval),
        (status = BAD_REQUEST, body = Problem, description = "The reason is too long"),
        (status = FORBIDDEN, body = Problem, description = "Only owners decide (`owners_only`)"),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "It is no longer pending"),
    )
)]
async fn reject_approval(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<RejectApprovalRequest>,
) -> ApiResult<Json<Approval>> {
    let (approval, _) = decidable(&state, &current, &id).await?;
    Ok(Json(
        super::reject(&state.agents, approval, body.reason, &current.user).await?,
    ))
}
