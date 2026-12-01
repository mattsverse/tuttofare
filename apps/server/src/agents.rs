//! Persistent agents: a database row each, run by the [`Supervisor`] as a pi process.

pub mod agui;
mod ask;
mod routes;
pub mod statuses;
pub mod stream;
pub mod subagents;
mod supervisor;
pub mod tools;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use routes::router;
pub use supervisor::{
    AgentEvent, AgentStatus, Answer, AnswerError, ChatStream, InputAnswer, InputField, InputKind,
    InputRequest, Question, RunState, SIGNED_IN, Settled, SkillDraft, StatusChange, Supervisor,
    history,
};

use crate::auth::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::time::now_millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DesiredState {
    Running,
    Stopped,
}

impl DesiredState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
        }
    }

    fn parse(value: &str) -> Self {
        if value == "running" {
            Self::Running
        } else {
            Self::Stopped
        }
    }
}

/// A [DiceBear](https://www.dicebear.com) style an avatar can use. Only styles whose artwork is
/// CC0 or free for commercial use are offered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AvatarStyle {
    #[default]
    BotttsNeutral,
    Pixelbot,
    VoxelBot,
    Thumbs,
    NotionistsNeutral,
    LoreleiNeutral,
    Glass,
    Shapes,
}

impl AvatarStyle {
    pub const ALL: [Self; 8] = [
        Self::BotttsNeutral,
        Self::Pixelbot,
        Self::VoxelBot,
        Self::Thumbs,
        Self::NotionistsNeutral,
        Self::LoreleiNeutral,
        Self::Glass,
        Self::Shapes,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BotttsNeutral => "bottts-neutral",
            Self::Pixelbot => "pixelbot",
            Self::VoxelBot => "voxel-bot",
            Self::Thumbs => "thumbs",
            Self::NotionistsNeutral => "notionists-neutral",
            Self::LoreleiNeutral => "lorelei-neutral",
            Self::Glass => "glass",
            Self::Shapes => "shapes",
        }
    }

    /// Unknown values (a style that was removed) fall back to the default.
    fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|style| style.as_str() == value)
            .unwrap_or_default()
    }
}

/// An agent's picture: the same style and seed always draw the same avatar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Avatar {
    pub style: AvatarStyle,
    /// Any text of 1 to 64 characters. Change it to get a different avatar in the same style.
    pub seed: String,
}

/// Where a sub-agent is with the task its parent gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Working on the task or on a message from its parent.
    Working,
    /// It finished and reported to its parent. A new message sets it working again.
    Done,
    /// It could not start or take the task.
    Failed,
    /// Its parent or the person stopped it.
    Cancelled,
}

impl TaskState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Working, Self::Done, Self::Failed, Self::Cancelled]
            .into_iter()
            .find(|state| state.as_str() == value)
    }
}

/// Where a sub-agent works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubagentComputer {
    /// In the working directory, and on the computer, of the agent that started it.
    #[default]
    Shared,
    /// On a computer and in a working directory of its own, both deleted with it.
    Separate,
}

impl SubagentComputer {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Separate => "separate",
        }
    }

    fn parse(value: &str) -> Self {
        if value == Self::Separate.as_str() {
            Self::Separate
        } else {
            Self::Shared
        }
    }
}

/// What makes an agent a sub-agent: its parent and the task it was started for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Subtask {
    pub parent_id: String,
    /// What the parent asked for, in a line.
    pub task: String,
    pub state: TaskState,
    /// Its last report to the parent.
    pub result: Option<String>,
    /// When it last finished, in epoch milliseconds.
    pub finished_at: Option<i64>,
    pub computer: SubagentComputer,
}

/// An agent's stored configuration.
#[derive(Debug, Clone)]
pub struct AgentRecord {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub description: String,
    pub avatar: Avatar,
    pub model: String,
    pub instructions: String,
    pub desired_state: DesiredState,
    /// Set for sub-agents.
    pub subtask: Option<Subtask>,
    /// How many sub-agents it may have running at once. 0 turns them off.
    pub max_subagents: i64,
    /// The model its sub-agents start on when `spawn_subagent` names none. `None`: its own.
    pub subagent_model: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// The `agents` columns [`AgentRow`] reads, as a literal for `concat!`.
macro_rules! columns {
    () => {
        "id, space_id, name, description, avatar_style, avatar_seed, model, instructions, \
         desired_state, parent_id, task, task_state, task_result, task_finished_at, \
         max_subagents, subagent_model, computer, created_at, updated_at"
    };
}

#[derive(sqlx::FromRow)]
struct AgentRow {
    id: String,
    space_id: String,
    name: String,
    description: String,
    avatar_style: String,
    avatar_seed: String,
    model: String,
    instructions: String,
    desired_state: String,
    parent_id: Option<String>,
    task: String,
    task_state: Option<String>,
    task_result: Option<String>,
    task_finished_at: Option<i64>,
    max_subagents: i64,
    subagent_model: String,
    computer: String,
    created_at: i64,
    updated_at: i64,
}

impl From<AgentRow> for AgentRecord {
    fn from(row: AgentRow) -> Self {
        let subtask = row.parent_id.map(|parent_id| Subtask {
            parent_id,
            task: row.task,
            state: row
                .task_state
                .as_deref()
                .and_then(TaskState::parse)
                .unwrap_or(TaskState::Working),
            result: row.task_result,
            finished_at: row.task_finished_at,
            computer: SubagentComputer::parse(&row.computer),
        });
        Self {
            avatar: Avatar {
                style: AvatarStyle::parse(&row.avatar_style),
                seed: if row.avatar_seed.is_empty() {
                    row.id.clone()
                } else {
                    row.avatar_seed
                },
            },
            id: row.id,
            space_id: row.space_id,
            name: row.name,
            description: row.description,
            model: row.model,
            instructions: row.instructions,
            desired_state: DesiredState::parse(&row.desired_state),
            subtask,
            max_subagents: row.max_subagents,
            subagent_model: Some(row.subagent_model).filter(|model| !model.is_empty()),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// The editable fields, already validated.
#[derive(Debug)]
pub struct AgentFields {
    pub name: String,
    pub description: String,
    /// `None` picks the default style with the new agent's id as the seed.
    pub avatar: Option<Avatar>,
    pub model: String,
    pub instructions: String,
    pub max_subagents: i64,
    pub subagent_model: Option<String>,
}

/// The most sub-agents a person can let one agent run at once.
pub const MAX_SUBAGENTS_LIMIT: i64 = 20;
/// The default for [`AgentRecord::max_subagents`].
pub const DEFAULT_MAX_SUBAGENTS: i64 = 5;

pub(crate) fn validate_max_subagents(max: i64) -> ApiResult<i64> {
    if !(0..=MAX_SUBAGENTS_LIMIT).contains(&max) {
        return Err(ApiError::BadRequest(
            "invalid_max_subagents",
            format!("Allow 0 to {MAX_SUBAGENTS_LIMIT} sub-agents at once."),
        ));
    }
    Ok(max)
}

pub(crate) fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_agent_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    // A sub-agent's name goes in the one-line header of what it sends its parent.
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "invalid_agent_name",
            "Enter the name on one line.".into(),
        ));
    }
    Ok(name.to_owned())
}

pub const MAX_DESCRIPTION: usize = 500;

pub(crate) fn validate_description(description: &str) -> ApiResult<String> {
    let description = description.trim();
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(ApiError::BadRequest(
            "invalid_description",
            format!("Keep the description under {MAX_DESCRIPTION} characters."),
        ));
    }
    Ok(description.to_owned())
}

pub(crate) fn validate_avatar(avatar: &Avatar) -> ApiResult<Avatar> {
    let seed = avatar.seed.trim();
    if seed.is_empty() || seed.chars().count() > 64 || seed.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "invalid_avatar",
            "Give the avatar a seed of 1 to 64 characters.".into(),
        ));
    }
    Ok(Avatar {
        style: avatar.style,
        seed: seed.to_owned(),
    })
}

/// A pi model pattern: `provider/model-id`, optionally with `:thinking`.
pub(crate) fn validate_model(model: &str) -> ApiResult<String> {
    let model = model.trim();
    let valid = model
        .split_once('/')
        .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
        && model.len() <= 200
        && !model.starts_with('-')
        && !model.chars().any(char::is_whitespace);
    if !valid {
        return Err(ApiError::BadRequest(
            "invalid_model",
            "Enter a model as provider/model-id, such as anthropic/claude-sonnet-5-5.".into(),
        ));
    }
    Ok(model.to_owned())
}

pub(crate) fn validate_instructions(instructions: &str) -> ApiResult<String> {
    if instructions.len() > 64 * 1024 {
        return Err(ApiError::BadRequest(
            "invalid_instructions",
            "Keep instructions under 64 KiB.".into(),
        ));
    }
    Ok(instructions.trim().to_owned())
}

/// The space's agents, without sub-agents.
pub(crate) async fn list(db: &Db, space_id: &str) -> ApiResult<Vec<AgentRecord>> {
    let rows: Vec<AgentRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM agents WHERE space_id = $1 AND parent_id IS NULL ORDER BY created_at"
    ))
    .bind(space_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// Ids of all the space's agents, sub-agents included.
pub(crate) async fn all_ids(db: &Db, space_id: &str) -> ApiResult<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM agents WHERE space_id = $1 ORDER BY created_at")
            .bind(space_id)
            .fetch_all(db.pool())
            .await?,
    )
}

/// Ids of sub-agents, anyone's, that finished their task before `before` (epoch milliseconds) and
/// have not been given more work since. Those on a separate computer count failing as finishing,
/// so their computer does not outlive them.
pub(crate) async fn done_subagents(db: &Db, before: i64) -> ApiResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM agents WHERE parent_id IS NOT NULL \
         AND (task_state = 'done' OR (task_state = 'failed' AND computer = 'separate')) \
         AND task_finished_at < $1 ORDER BY task_finished_at",
    )
    .bind(before)
    .fetch_all(db.pool())
    .await?)
}

/// The agent's sub-agents, oldest first.
pub(crate) async fn children(db: &Db, parent_id: &str) -> ApiResult<Vec<AgentRecord>> {
    let rows: Vec<AgentRow> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM agents WHERE parent_id = $1 ORDER BY created_at"
    ))
    .bind(parent_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// An agent by id, whoever owns it. Callers that act for a person use [`get_for`].
pub(crate) async fn get(db: &Db, id: &str) -> ApiResult<Option<AgentRecord>> {
    let row: Option<AgentRow> =
        sqlx::query_as(concat!("SELECT ", columns!(), " FROM agents WHERE id = $1"))
            .bind(id)
            .fetch_optional(db.pool())
            .await?;
    Ok(row.map(Into::into))
}

/// The agent if the signed-in person belongs to its space. Agents of other spaces are reported
/// as not found.
pub(crate) async fn get_for(db: &Db, current: &CurrentUser, id: &str) -> ApiResult<AgentRecord> {
    let agent = get(db, id).await?.ok_or(ApiError::NotFound)?;
    crate::spaces::require_member(db, current, &agent.space_id).await?;
    Ok(agent)
}

pub(crate) async fn create(
    db: &Db,
    space_id: &str,
    fields: AgentFields,
    desired_state: DesiredState,
) -> ApiResult<AgentRecord> {
    insert(db, space_id, fields, desired_state, None).await
}

/// Creates a running sub-agent of `parent_id`, working on `task`.
pub(crate) async fn create_subagent(
    db: &Db,
    space_id: &str,
    fields: AgentFields,
    parent_id: &str,
    task: &str,
    computer: SubagentComputer,
) -> ApiResult<AgentRecord> {
    let subtask = Subtask {
        parent_id: parent_id.to_owned(),
        task: task.to_owned(),
        state: TaskState::Working,
        result: None,
        finished_at: None,
        computer,
    };
    insert(db, space_id, fields, DesiredState::Running, Some(subtask)).await
}

async fn insert(
    db: &Db,
    space_id: &str,
    fields: AgentFields,
    desired_state: DesiredState,
    subtask: Option<Subtask>,
) -> ApiResult<AgentRecord> {
    let now = now_millis();
    let id = uuid::Uuid::now_v7().to_string();
    let agent = AgentRecord {
        avatar: fields.avatar.unwrap_or_else(|| Avatar {
            style: AvatarStyle::default(),
            seed: id.clone(),
        }),
        id,
        space_id: space_id.to_owned(),
        name: fields.name,
        description: fields.description,
        model: fields.model,
        instructions: fields.instructions,
        desired_state,
        subtask,
        max_subagents: fields.max_subagents,
        subagent_model: fields.subagent_model,
        created_at: now,
        updated_at: now,
    };
    let subtask = agent.subtask.as_ref();
    sqlx::query(concat!(
        "INSERT INTO agents (",
        columns!(),
        ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)"
    ))
    .bind(&agent.id)
    .bind(&agent.space_id)
    .bind(&agent.name)
    .bind(&agent.description)
    .bind(agent.avatar.style.as_str())
    .bind(&agent.avatar.seed)
    .bind(&agent.model)
    .bind(&agent.instructions)
    .bind(agent.desired_state.as_str())
    .bind(subtask.map(|subtask| subtask.parent_id.as_str()))
    .bind(subtask.map_or("", |subtask| subtask.task.as_str()))
    .bind(subtask.map(|subtask| subtask.state.as_str()))
    .bind(subtask.and_then(|subtask| subtask.result.as_deref()))
    .bind(subtask.and_then(|subtask| subtask.finished_at))
    .bind(agent.max_subagents)
    .bind(agent.subagent_model.as_deref().unwrap_or(""))
    .bind(subtask.map_or("shared", |subtask| subtask.computer.as_str()))
    .bind(agent.created_at)
    .bind(agent.updated_at)
    .execute(db.pool())
    .await?;
    Ok(agent)
}

/// Records where a sub-agent is with its task. `result` and `finished_at` are kept when `None`.
pub(crate) async fn set_task_state(
    db: &Db,
    id: &str,
    state: TaskState,
    result: Option<&str>,
    finished_at: Option<i64>,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE agents SET task_state = $1, task_result = COALESCE($2, task_result), \
         task_finished_at = COALESCE($3, task_finished_at) WHERE id = $4 AND parent_id IS NOT NULL",
    )
    .bind(state.as_str())
    .bind(result)
    .bind(finished_at)
    .bind(id)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// Sets a sub-agent working on new work from its parent, as of now.
pub(crate) async fn assign_task(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query(
        "UPDATE agents SET task_state = $1, task_assigned_at = $2 \
         WHERE id = $3 AND parent_id IS NOT NULL",
    )
    .bind(TaskState::Working.as_str())
    .bind(now_millis())
    .bind(id)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// Records a sub-agent's report of the run that settled at `settled_at` (epoch milliseconds) and
/// that it finished now, unless it was cancelled or got new work since that run (in the same
/// millisecond counts as since: such a run stays working rather than risk ending new work). False
/// when so.
pub(crate) async fn finish_task(
    db: &Db,
    id: &str,
    settled_at: i64,
    state: TaskState,
    result: &str,
) -> ApiResult<bool> {
    let finished = sqlx::query(
        "UPDATE agents SET task_state = $1, task_result = $2, task_finished_at = $3 \
         WHERE id = $4 AND parent_id IS NOT NULL AND task_state <> $5 AND task_assigned_at < $6",
    )
    .bind(state.as_str())
    .bind(result)
    .bind(now_millis())
    .bind(id)
    .bind(TaskState::Cancelled.as_str())
    .bind(settled_at)
    .execute(db.pool())
    .await?;
    Ok(finished.rows_affected() > 0)
}

/// Marks a working sub-agent failed as of `at` (epoch milliseconds). False when it was not
/// working, such as when its failure was already reported.
pub(crate) async fn claim_failure(db: &Db, id: &str, at: i64) -> ApiResult<bool> {
    let claimed = sqlx::query(
        "UPDATE agents SET task_state = $1, task_finished_at = $2 \
         WHERE id = $3 AND parent_id IS NOT NULL AND task_state = $4",
    )
    .bind(TaskState::Failed.as_str())
    .bind(at)
    .bind(id)
    .bind(TaskState::Working.as_str())
    .execute(db.pool())
    .await?;
    Ok(claimed.rows_affected() > 0)
}

/// Sets only the desired state, so a change by the supervisor cannot undo a concurrent edit.
pub(crate) async fn set_desired_state(db: &Db, id: &str, desired: DesiredState) -> ApiResult<()> {
    sqlx::query("UPDATE agents SET desired_state = $1, updated_at = $2 WHERE id = $3")
        .bind(desired.as_str())
        .bind(now_millis())
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Sets only the description and avatar, so an agent changing them cannot undo a concurrent edit
/// of its other fields, such as being stopped.
pub(crate) async fn update_profile(
    db: &Db,
    id: &str,
    description: &str,
    avatar: &Avatar,
) -> ApiResult<()> {
    sqlx::query(
        "UPDATE agents SET description = $1, avatar_style = $2, avatar_seed = $3, updated_at = $4 \
         WHERE id = $5",
    )
    .bind(description)
    .bind(avatar.style.as_str())
    .bind(&avatar.seed)
    .bind(now_millis())
    .bind(id)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub(crate) async fn update(db: &Db, agent: &AgentRecord) -> ApiResult<()> {
    sqlx::query(
        "UPDATE agents SET name = $1, description = $2, avatar_style = $3, avatar_seed = $4, \
         model = $5, instructions = $6, desired_state = $7, max_subagents = $8, subagent_model = $9, \
         updated_at = $10 WHERE id = $11",
    )
    .bind(&agent.name)
    .bind(&agent.description)
    .bind(agent.avatar.style.as_str())
    .bind(&agent.avatar.seed)
    .bind(&agent.model)
    .bind(&agent.instructions)
    .bind(agent.desired_state.as_str())
    .bind(agent.max_subagents)
    .bind(agent.subagent_model.as_deref().unwrap_or(""))
    .bind(agent.updated_at)
    .bind(&agent.id)
    .execute(db.pool())
    .await?;
    Ok(())
}

pub(crate) async fn delete(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM agents WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// Ids of every agent that should be running, oldest first.
pub(crate) async fn running_ids(db: &Db) -> ApiResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM agents WHERE desired_state = 'running' ORDER BY created_at",
    )
    .fetch_all(db.pool())
    .await?)
}

/// Ids of the space's agents that should be running, sub-agents included, oldest first.
pub(crate) async fn running_ids_in_space(db: &Db, space_id: &str) -> ApiResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM agents WHERE space_id = $1 AND desired_state = 'running' \
         ORDER BY created_at",
    )
    .bind(space_id)
    .fetch_all(db.pool())
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_models() {
        assert!(validate_model("anthropic/claude-sonnet-5-5").is_ok());
        assert!(validate_model(" openai/gpt-5:high ").is_ok());
        for bad in ["", "sonnet", "/x", "x/", "a/b c", "--help/x"] {
            assert!(validate_model(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn avatar_styles_round_trip() {
        for style in AvatarStyle::ALL {
            assert_eq!(AvatarStyle::parse(style.as_str()), style);
            assert_eq!(
                serde_json::to_value(style).unwrap(),
                serde_json::json!(style.as_str())
            );
        }
        assert_eq!(AvatarStyle::parse("gone"), AvatarStyle::BotttsNeutral);
    }

    #[test]
    fn validates_avatars() {
        let avatar = |seed: &str| Avatar {
            style: AvatarStyle::Glass,
            seed: seed.into(),
        };
        assert_eq!(validate_avatar(&avatar(" a ")).unwrap().seed, "a");
        for bad in ["", "  ", "a\nb", &"x".repeat(65)] {
            assert!(validate_avatar(&avatar(bad)).is_err(), "{bad:?}");
        }
    }
}
