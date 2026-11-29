use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{Author, Skill, SkillFields};
use crate::app::AppState;
use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult, Problem};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_skills, create_skill))
        .routes(routes!(update_skill, delete_skill))
        .routes(routes!(get_agent_skills, set_agent_skills))
        .routes(routes!(save_skill_draft))
        .routes(routes!(discard_skill_draft))
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateSkillRequest {
    /// Lowercase letters, digits and single hyphens, such as `release-notes`.
    pub name: String,
    /// What the skill does and when to use it.
    pub description: String,
    /// The Markdown instructions, without front matter.
    pub body: String,
}

/// Changes to a skill. Omitted fields keep their value.
#[derive(Deserialize, ToSchema)]
pub(super) struct UpdateSkillRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub body: Option<String>,
    /// True lets agents use it without asking; false makes each use ask a person again.
    pub always_allowed: Option<bool>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(super) struct AgentSkills {
    pub skill_ids: Vec<String>,
}

/// The space's skills.
#[utoipa::path(
    get,
    path = "/api/v1/spaces/{space_id}/skills",
    tag = "skills",
    operation_id = "listSkills",
    params(("space_id" = String, Path)),
    responses((status = OK, body = Vec<Skill>), (status = NOT_FOUND, body = Problem))
)]
async fn list_skills(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
) -> ApiResult<Json<Vec<Skill>>> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    Ok(Json(super::list(&state.db, &space_id).await?))
}

/// Adds a skill to the space. Turn it on for agents with `setAgentSkills`.
#[utoipa::path(
    post,
    path = "/api/v1/spaces/{space_id}/skills",
    tag = "skills",
    operation_id = "createSkill",
    params(("space_id" = String, Path)),
    request_body = CreateSkillRequest,
    responses(
        (status = CREATED, body = Skill),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The name is taken in the space"),
    )
)]
async fn create_skill(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(space_id): Path<String>,
    Json(body): Json<CreateSkillRequest>,
) -> ApiResult<(StatusCode, Json<Skill>)> {
    crate::spaces::require_member(&state.db, &current, &space_id).await?;
    let fields = SkillFields::new(&body.name, &body.description, &body.body)?;
    let skill = super::create(
        &state.db,
        &space_id,
        fields,
        Author::Person(&current.user.id),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(skill)))
}

/// Changes a skill. Agents that use it see the change at once, or after their current work.
/// Agents ask a person before each use of a skill unless it is always allowed.
#[utoipa::path(
    patch,
    path = "/api/v1/skills/{id}",
    tag = "skills",
    operation_id = "updateSkill",
    params(("id" = String, Path)),
    request_body = UpdateSkillRequest,
    responses(
        (status = OK, body = Skill),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem),
        (status = CONFLICT, body = Problem, description = "The name is taken in the space"),
    )
)]
async fn update_skill(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateSkillRequest>,
) -> ApiResult<Json<Skill>> {
    let mut skill = get_for(&state, &current, &id).await?;
    if body.name.is_some() || body.description.is_some() || body.body.is_some() {
        let fields = SkillFields::new(
            body.name.as_deref().unwrap_or(&skill.name),
            body.description.as_deref().unwrap_or(&skill.description),
            body.body.as_deref().unwrap_or(&skill.body),
        )?;
        super::update(&state.db, &mut skill, fields).await?;
        let users = super::agents_using(&state.db, &skill.id).await?;
        state.agents.refresh_skills(&users).await;
    }
    if let Some(allowed) = body.always_allowed
        && allowed != skill.always_allowed_at.is_some()
    {
        super::set_always_allowed(&state.db, &mut skill, allowed).await?;
    }
    Ok(Json(skill))
}

/// Deletes a skill. Agents that used it stop seeing it.
#[utoipa::path(
    delete,
    path = "/api/v1/skills/{id}",
    tag = "skills",
    operation_id = "deleteSkill",
    params(("id" = String, Path)),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = Problem))
)]
async fn delete_skill(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let skill = get_for(&state, &current, &id).await?;
    let users = super::agents_using(&state.db, &skill.id).await?;
    super::delete(&state.db, &skill.id).await?;
    state.agents.refresh_skills(&users).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The skills an agent uses.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/skills",
    tag = "skills",
    operation_id = "getAgentSkills",
    params(("id" = String, Path, description = "Agent id")),
    responses((status = OK, body = AgentSkills), (status = NOT_FOUND, body = Problem))
)]
async fn get_agent_skills(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> ApiResult<Json<AgentSkills>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    Ok(Json(AgentSkills {
        skill_ids: super::ids_for_agent(&state.db, &agent.id).await?,
    }))
}

/// Chooses the skills an agent uses. A running agent picks them up without restarting, after its
/// current work.
#[utoipa::path(
    put,
    path = "/api/v1/agents/{id}/skills",
    tag = "skills",
    operation_id = "setAgentSkills",
    params(("id" = String, Path, description = "Agent id")),
    request_body = AgentSkills,
    responses(
        (status = OK, body = AgentSkills),
        (status = BAD_REQUEST, body = Problem, description = "A skill does not exist"),
        (status = NOT_FOUND, body = Problem),
    )
)]
async fn set_agent_skills(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<AgentSkills>,
) -> ApiResult<Json<AgentSkills>> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    let available = super::list(&state.db, &agent.space_id).await?;
    let mut wanted: Vec<String> = Vec::new();
    for skill_id in body.skill_ids {
        if !available.iter().any(|skill| skill.id == skill_id) {
            return Err(ApiError::BadRequest(
                "unknown_skill",
                "One of those skills does not exist.".into(),
            ));
        }
        if !wanted.contains(&skill_id) {
            wanted.push(skill_id);
        }
    }
    wanted.sort();
    let before = super::ids_for_agent(&state.db, &agent.id).await?;
    if before != wanted {
        super::set_for_agent(&state.db, &agent.id, &wanted).await?;
        state
            .agents
            .refresh_skills(std::slice::from_ref(&agent.id))
            .await;
    }
    Ok(Json(AgentSkills { skill_ids: wanted }))
}

/// The skill if the signed-in person belongs to its space. Skills of other spaces are not found.
async fn get_for(state: &AppState, current: &CurrentUser, id: &str) -> ApiResult<Skill> {
    let skill = super::get(&state.db, id).await?.ok_or(ApiError::NotFound)?;
    crate::spaces::require_member(&state.db, current, &skill.space_id).await?;
    Ok(skill)
}

/// Saves the agent's draft of a skill (`status.skill_drafts`), as given here with the person's
/// edits, and turns it on for the agent. The person is its author.
#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/skill-drafts/{draft_id}/save",
    tag = "skills",
    operation_id = "saveSkillDraft",
    params(("id" = String, Path, description = "Agent id"), ("draft_id" = String, Path)),
    request_body = CreateSkillRequest,
    responses(
        (status = CREATED, body = Skill),
        (status = BAD_REQUEST, body = Problem),
        (status = NOT_FOUND, body = Problem, description = "No such agent, or no such draft (saved or discarded already)"),
        (status = CONFLICT, body = Problem, description = "The name is taken in the space"),
    )
)]
async fn save_skill_draft(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, draft_id)): Path<(String, String)>,
    Json(body): Json<CreateSkillRequest>,
) -> ApiResult<(StatusCode, Json<Skill>)> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    let fields = SkillFields::new(&body.name, &body.description, &body.body)?;
    // Taken while it is saved, so a second save or a discard meanwhile finds nothing.
    let draft = state
        .agents
        .take_skill_draft(&agent.id, &draft_id)
        .ok_or(ApiError::NotFound)?;
    let skill = match super::create_for_agent(
        &state.db,
        &agent.space_id,
        fields,
        &current.user.id,
        &agent.id,
    )
    .await
    {
        Ok(skill) => skill,
        Err(error) => {
            state.agents.restore_skill_draft(&agent.id, draft);
            return Err(error);
        }
    };
    state
        .agents
        .refresh_skills(std::slice::from_ref(&agent.id))
        .await;
    Ok((StatusCode::CREATED, Json(skill)))
}

/// Throws away the agent's draft of a skill.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}/skill-drafts/{draft_id}",
    tag = "skills",
    operation_id = "discardSkillDraft",
    params(("id" = String, Path, description = "Agent id"), ("draft_id" = String, Path)),
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = Problem, description = "No such agent, or no such draft"),
    )
)]
async fn discard_skill_draft(
    State(state): State<AppState>,
    current: CurrentUser,
    Path((id, draft_id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let agent = crate::agents::get_for(&state.db, &current, &id).await?;
    if state.agents.drop_skill_draft(&agent.id, &draft_id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}
