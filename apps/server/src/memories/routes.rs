use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{MAX_LIST, Memory};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(list_memories))
}

#[derive(Deserialize)]
pub(super) struct ListMemoriesQuery {
    #[serde(default)]
    pub query: String,
}

/// The agent's memories: those matching `query`, best match first, or else pinned ones then the
/// latest. Only the agent writes them.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/memories",
    tag = "memories",
    operation_id = "listAgentMemories",
    params(
        ("id" = String, Path, description = "Agent id"),
        ("query" = Option<String>, Query, description = "Words to look for"),
    ),
    responses((status = OK, body = Vec<Memory>), (status = NOT_FOUND, body = Problem))
)]
async fn list_memories(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Query(query): Query<ListMemoriesQuery>,
) -> ApiResult<Json<Vec<Memory>>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    let memories = state
        .agents
        .memories()
        .search(&agent.id, &query.query, MAX_LIST)
        .await?;
    Ok(Json(memories))
}
